//! Helper (child, workflow child and Watchdog) model calls through the ported subagent
//! inference protocol.
//!
//! TS wraps every helper `streamFn` with `ElectronSubagentInferenceIsolation.wrap`, which sends
//! the request to a utility process owned by `SubagentInferenceProcessOwner`. The Rust app keeps
//! the owner and the protocol but runs the worker in-process (plan §8.6, v0.4 deviations): the
//! request is shaped and validated by `toSubagentInferenceWireMessage`, budgets, sequencing,
//! reconstruction, terminal acknowledgement and cancellation are the owner's, and the worker side
//! is `aiden_subagents::inference_in_process`. This module converts between pi's Rust types and
//! the protocol's JSON at both ends.

use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use aiden_pi_ai::{
    AbortHandle, AssistantMessage, AssistantMessageEvent, Content, Context, EventStream, Message, StopReason, Tool,
    ToolCall,
};
use aiden_subagents::inference_in_process::{
    InProcessProviderRequest, InProcessProviderStreamFn, in_process_inference_owner, in_process_start_request,
};
use aiden_subagents::inference_process::{InferenceStreamEvent, InferenceStreamHooks};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::turns::generation::PiRuntime;

/// One helper model call: the same stream [`PiRuntime::stream_child_with_thinking`] returns, but
/// carried through the inference owner and its in-process worker.
pub(crate) fn stream_helper_call(
    pi: &PiRuntime,
    provider_id: &str,
    model_id: &str,
    thinking_level: Option<&str>,
    system_prompt: String,
    messages: Vec<Message>,
    tools: Vec<Tool>,
) -> Result<(EventStream, AbortHandle), String> {
    stream_helper_call_for_chat(pi, None, provider_id, model_id, thinking_level, system_prompt, messages, tools)
}

/// [`stream_helper_call`] for a chat's helper child: the worker's provider request goes through
/// [`PiRuntime::stream_child_for_chat`] (TS registry `childStreamOptions`: usage-limit wait,
/// chat spending recheck and the chat's spending meter).
#[allow(clippy::too_many_arguments, reason = "stream_helper_call plus the owning chat")]
pub(crate) fn stream_helper_call_for_chat(
    pi: &PiRuntime,
    chat_id: Option<&str>,
    provider_id: &str,
    model_id: &str,
    thinking_level: Option<&str>,
    system_prompt: String,
    messages: Vec<Message>,
    tools: Vec<Tool>,
) -> Result<(EventStream, AbortHandle), String> {
    let mut options = serde_json::Map::new();
    if let Some(level) = thinking_level.filter(|level| *level != "off") {
        options.insert("reasoning".to_owned(), Value::String(level.to_owned()));
    }
    stream_through_owner(pi, chat_id, provider_id, model_id, options, system_prompt, messages, tools)
}

/// A helper call that runs once (the Watchdog's review): no tools, `maxTokens` and no prompt cache.
pub(crate) fn stream_one_off_helper_call(
    pi: &PiRuntime,
    provider_id: &str,
    model_id: &str,
    options: &aiden_pi_ai::SimpleStreamOptions,
    system_prompt: String,
    messages: Vec<Message>,
) -> Result<(EventStream, AbortHandle), String> {
    let mut wire = serde_json::Map::new();
    if let Some(level) = options.reasoning.as_deref().filter(|level| *level != "off") {
        wire.insert("reasoning".to_owned(), json!(level));
    }
    wire.insert("maxTokens".to_owned(), json!(options.max_tokens));
    wire.insert("cacheRetention".to_owned(), json!("none"));
    stream_through_owner(pi, None, provider_id, model_id, wire, system_prompt, messages, Vec::new())
}

#[allow(clippy::too_many_arguments, reason = "stream_helper_call_for_chat with its shaped options")]
fn stream_through_owner(
    pi: &PiRuntime,
    chat_id: Option<&str>,
    provider_id: &str,
    model_id: &str,
    options: serde_json::Map<String, Value>,
    system_prompt: String,
    messages: Vec<Message>,
    tools: Vec<Tool>,
) -> Result<(EventStream, AbortHandle), String> {
    let model = pi.child_model_value(provider_id, model_id)?;
    let context = serde_json::to_value(Context {
        system_prompt: Some(system_prompt),
        messages,
        tools: (!tools.is_empty()).then_some(tools),
    })
    .map_err(|_| "The isolated provider request could not be serialized.".to_owned())?;
    static NEXT_REQUEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let request_id =
        format!("helper-{}-{}", std::process::id(), NEXT_REQUEST.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let request = in_process_start_request(&request_id, model.clone(), context, Value::Object(options));

    let owner = in_process_inference_owner(pi_provider(
        pi.clone(),
        chat_id.map(str::to_owned),
        provider_id.to_owned(),
        model_id.to_owned(),
    ));
    let signal = CancellationToken::new();
    let mut events = owner.stream(
        request,
        InferenceStreamHooks { model, on_payload: None, on_response: None, on_terminal: None },
        Some(signal.clone()),
    );

    let abort = AbortHandle::new();
    let (tx, rx) = std_mpsc::channel::<AssistantMessageEvent>();
    let abort_watch = abort.clone();
    tokio::spawn(async move {
        // pi's `AbortSignal` is a flag: watch it while the stream is open.
        let watcher = {
            let signal = signal.clone();
            let abort = abort_watch.clone();
            tokio::spawn(async move {
                while !abort.is_aborted() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                signal.cancel();
            })
        };
        let mut partial: Option<Value> = None;
        while let Some(event) = events.next().await {
            let terminal = event.is_terminal();
            if let Some(converted) = to_pi_event(event, &mut partial)
                && tx.send(converted).is_err()
            {
                signal.cancel();
                break;
            }
            if terminal {
                break;
            }
        }
        watcher.abort();
        drop(owner);
    });
    Ok((EventStream::new(rx, abort.clone()), abort))
}

/// The worker's provider: the request the owner shaped, decoded back into pi types and streamed
/// by the model runtime; events go out as pi `AssistantMessageEvent` JSON with `partial` folded.
fn pi_provider(
    pi: PiRuntime,
    chat_id: Option<String>,
    provider_id: String,
    model_id: String,
) -> InProcessProviderStreamFn {
    std::sync::Arc::new(move |request: InProcessProviderRequest| {
        let context: Context = serde_json::from_value(request.context.clone())
            .map_err(|_| "The isolated provider request could not be decoded.".to_owned())?;
        let reasoning = request.options.get("reasoning").and_then(Value::as_str).map(str::to_owned);
        let (stream, abort) = match chat_id.as_deref() {
            Some(chat_id) => pi.stream_child_for_chat(
                chat_id,
                &provider_id,
                &model_id,
                reasoning.as_deref(),
                context.system_prompt.unwrap_or_default(),
                context.messages,
                context.tools.unwrap_or_default(),
            )?,
            None => pi.stream_side_call(
                &provider_id,
                &model_id,
                aiden_pi_ai::SimpleStreamOptions {
                    reasoning,
                    max_tokens: request.options.get("maxTokens").and_then(Value::as_f64),
                    cache_retention: (request.options.get("cacheRetention").and_then(Value::as_str) == Some("none"))
                        .then_some(aiden_pi_ai::CacheRetention::None),
                    ..aiden_pi_ai::SimpleStreamOptions::default()
                },
                context.system_prompt.unwrap_or_default(),
                context.messages,
                context.tools.unwrap_or_default(),
            )?,
        };
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let cancel = request.cancel.clone();
        let abort_on_cancel = abort.clone();
        tokio::spawn(async move {
            cancel.cancelled().await;
            abort_on_cancel.abort();
        });
        let skeleton = partial_skeleton(&request.model);
        let cancel = request.cancel;
        tokio::task::spawn_blocking(move || {
            let mut stream = stream;
            let mut partial = skeleton;
            let poll = std::time::Duration::from_millis(25);
            loop {
                if cancel.is_cancelled() {
                    abort.abort();
                }
                let event = match stream.next_event_timeout(poll) {
                    Ok(Some(event)) => event,
                    Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                };
                if cancel.is_cancelled() {
                    abort.abort();
                }
                let value = to_wire_event(&event, &mut partial);
                if tx.send(value).is_err() {
                    abort.abort();
                    break;
                }
            }
        });
        Ok(rx)
    })
}

/// pi's empty `output` (`AssistantMessage.pending`) as JSON.
fn partial_skeleton(model: &Value) -> Value {
    json!({
        "role": "assistant",
        "content": [],
        "api": model.get("api").cloned().unwrap_or(Value::Null),
        "provider": model.get("provider").cloned().unwrap_or(Value::Null),
        "model": model.get("id").cloned().unwrap_or(Value::Null),
        "usage": {
            "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
        },
        "stopReason": "stop",
        "timestamp": 0,
    })
}

fn set_block(partial: &mut Value, index: usize, block: Value) {
    if let Some(content) = partial.get_mut("content").and_then(Value::as_array_mut) {
        if index < content.len() {
            content[index] = block;
        } else {
            while content.len() < index {
                content.push(json!({ "type": "text", "text": "" }));
            }
            content.push(block);
        }
    }
}

fn append_block_field(partial: &mut Value, index: usize, field: &str, delta: &str) {
    if let Some(block) = partial.get_mut("content").and_then(|c| c.get_mut(index)).and_then(Value::as_object_mut) {
        let existing = block.get(field).and_then(Value::as_str).unwrap_or("").to_owned();
        block.insert(field.to_owned(), Value::String(format!("{existing}{delta}")));
    }
}

fn tool_call_value(call: &ToolCall) -> Value {
    serde_json::to_value(Content::ToolCall(call.clone())).unwrap_or(Value::Null)
}

/// pi `AssistantMessageEvent` → wire JSON (TS events carry `partial`; the worker compacts them).
fn to_wire_event(event: &AssistantMessageEvent, partial: &mut Value) -> Value {
    let with_partial = |kind: &str, index: Option<usize>, partial: &Value| {
        let mut out = json!({ "type": kind, "partial": partial });
        if let Some(i) = index {
            out["contentIndex"] = json!(i);
        }
        out
    };
    match event {
        AssistantMessageEvent::Start => with_partial("start", None, partial),
        AssistantMessageEvent::TextStart { content_index } => {
            set_block(partial, *content_index, json!({ "type": "text", "text": "" }));
            with_partial("text_start", Some(*content_index), partial)
        }
        AssistantMessageEvent::TextDelta { content_index, delta } => {
            append_block_field(partial, *content_index, "text", delta);
            json!({ "type": "text_delta", "contentIndex": content_index, "delta": delta, "partial": partial })
        }
        AssistantMessageEvent::TextEnd { content_index, content } => {
            set_block(partial, *content_index, json!({ "type": "text", "text": content }));
            json!({ "type": "text_end", "contentIndex": content_index, "content": content, "partial": partial })
        }
        AssistantMessageEvent::ThinkingStart { content_index } => {
            set_block(partial, *content_index, json!({ "type": "thinking", "thinking": "" }));
            with_partial("thinking_start", Some(*content_index), partial)
        }
        AssistantMessageEvent::ThinkingDelta { content_index, delta } => {
            append_block_field(partial, *content_index, "thinking", delta);
            json!({ "type": "thinking_delta", "contentIndex": content_index, "delta": delta, "partial": partial })
        }
        AssistantMessageEvent::ThinkingEnd { content_index, content } => {
            set_block(partial, *content_index, json!({ "type": "thinking", "thinking": content }));
            json!({ "type": "thinking_end", "contentIndex": content_index, "content": content, "partial": partial })
        }
        AssistantMessageEvent::ToolcallStart { content_index, partial: call } => {
            set_block(partial, *content_index, tool_call_value(call));
            with_partial("toolcall_start", Some(*content_index), partial)
        }
        AssistantMessageEvent::ToolcallDelta { content_index, delta, partial: call } => {
            set_block(partial, *content_index, tool_call_value(call));
            json!({ "type": "toolcall_delta", "contentIndex": content_index, "delta": delta, "partial": partial })
        }
        AssistantMessageEvent::ToolcallEnd { content_index, tool_call } => {
            let value = tool_call_value(tool_call);
            set_block(partial, *content_index, value.clone());
            json!({ "type": "toolcall_end", "contentIndex": content_index, "toolCall": value, "partial": partial })
        }
        AssistantMessageEvent::Done { reason, message } => json!({
            "type": "done",
            "reason": serde_json::to_value(reason).unwrap_or(Value::Null),
            "message": wire_message(message),
        }),
        AssistantMessageEvent::Error { reason, error } => json!({
            "type": "error",
            "reason": serde_json::to_value(reason).unwrap_or(Value::Null),
            "error": wire_message(error),
        }),
    }
}

/// A terminal message as wire JSON: JS millisecond timestamps are integers on the wire.
fn wire_message(message: &AssistantMessage) -> Value {
    let mut value = serde_json::to_value(message).unwrap_or(Value::Null);
    if let Some(obj) = value.as_object_mut() {
        // pi tags the role on `Message`, not on a bare `AssistantMessage`; the wire shape needs it.
        obj.insert("role".to_owned(), json!("assistant"));
        let ms = message.timestamp;
        let integral = if ms.is_finite() && ms >= 0.0 { ms.round() as u64 } else { 0 };
        obj.insert("timestamp".to_owned(), json!(integral));
    }
    value
}

fn partial_tool_call(partial: &Value, index: usize) -> ToolCall {
    partial
        .get("content")
        .and_then(|c| c.get(index))
        .cloned()
        .and_then(|block| serde_json::from_value::<Content>(block).ok())
        .and_then(|content| match content {
            Content::ToolCall(call) => Some(call),
            _ => None,
        })
        .unwrap_or(ToolCall {
            id: String::new(),
            name: String::new(),
            arguments: aiden_json::Object::new(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        })
}

fn stop_reason(reason: &str) -> StopReason {
    serde_json::from_value(Value::String(reason.to_owned())).unwrap_or(StopReason::Error)
}

/// The owner's reconstructed message as pi's `AssistantMessage`; one that cannot be decoded is a
/// safe provider failure (TS hands the reconstructed object straight to pi).
fn assistant_message(value: Value, reason: &str) -> AssistantMessage {
    serde_json::from_value::<AssistantMessage>(value.clone()).unwrap_or_else(|_| {
        let mut fallback = value;
        if let Some(obj) = fallback.as_object_mut() {
            obj.insert("stopReason".to_owned(), Value::String(reason.to_owned()));
            obj.insert("content".to_owned(), json!([]));
        }
        serde_json::from_value(fallback).unwrap_or_else(|_| AssistantMessage {
            content: Vec::new(),
            api: String::new(),
            provider: String::new(),
            model: String::new(),
            response_model: None,
            response_id: None,
            provider_thinking_level: None,
            thinking_level: None,
            diagnostics: None,
            usage: aiden_pi_ai::Usage::default(),
            stop_reason: StopReason::Error,
            deferred: None,
            error_message: Some("The isolated provider request failed.".to_owned()),
            raw_stop_reason: None,
            end_turn: None,
            timestamp: 0.0,
            duration_ms: None,
        })
    })
}

/// Owner event → pi `AssistantMessageEvent` (tool-call start/delta carry their block of `partial`).
fn to_pi_event(event: InferenceStreamEvent, last_partial: &mut Option<Value>) -> Option<AssistantMessageEvent> {
    Some(match event {
        InferenceStreamEvent::Start { partial } => {
            *last_partial = Some(partial);
            AssistantMessageEvent::Start
        }
        InferenceStreamEvent::TextStart { content_index, partial } => {
            *last_partial = Some(partial);
            AssistantMessageEvent::TextStart { content_index }
        }
        InferenceStreamEvent::TextDelta { content_index, delta, partial } => {
            *last_partial = Some(partial);
            AssistantMessageEvent::TextDelta { content_index, delta }
        }
        InferenceStreamEvent::TextEnd { content_index, content, partial } => {
            *last_partial = Some(partial);
            AssistantMessageEvent::TextEnd { content_index, content }
        }
        InferenceStreamEvent::ThinkingStart { content_index, partial } => {
            *last_partial = Some(partial);
            AssistantMessageEvent::ThinkingStart { content_index }
        }
        InferenceStreamEvent::ThinkingDelta { content_index, delta, partial } => {
            *last_partial = Some(partial);
            AssistantMessageEvent::ThinkingDelta { content_index, delta }
        }
        InferenceStreamEvent::ThinkingEnd { content_index, content, partial } => {
            *last_partial = Some(partial);
            AssistantMessageEvent::ThinkingEnd { content_index, content }
        }
        InferenceStreamEvent::ToolcallStart { content_index, partial } => {
            let call = partial_tool_call(&partial, content_index);
            *last_partial = Some(partial);
            AssistantMessageEvent::ToolcallStart { content_index, partial: call }
        }
        InferenceStreamEvent::ToolcallDelta { content_index, delta, partial } => {
            let call = partial_tool_call(&partial, content_index);
            *last_partial = Some(partial);
            AssistantMessageEvent::ToolcallDelta { content_index, delta, partial: call }
        }
        InferenceStreamEvent::ToolcallEnd { content_index, tool_call, partial } => {
            *last_partial = Some(partial);
            let tool_call = serde_json::from_value::<Content>(tool_call)
                .ok()
                .and_then(|c| match c {
                    Content::ToolCall(call) => Some(call),
                    _ => None,
                })
                .unwrap_or_else(|| partial_tool_call(last_partial.as_ref().unwrap_or(&Value::Null), content_index));
            AssistantMessageEvent::ToolcallEnd { content_index, tool_call }
        }
        InferenceStreamEvent::Done { reason, message } => {
            let value = serde_json::to_value(&message).ok()?;
            AssistantMessageEvent::Done { reason: stop_reason(&reason), message: assistant_message(value, &reason) }
        }
        InferenceStreamEvent::Error { reason, error } => {
            let value = serde_json::to_value(&error).ok()?;
            AssistantMessageEvent::Error { reason: stop_reason(&reason), error: assistant_message(value, &reason) }
        }
    })
}

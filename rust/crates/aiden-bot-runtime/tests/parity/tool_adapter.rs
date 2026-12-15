//! port-of: main/services/bot-runtime/tool-adapter.test.ts

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::durable_harness::{
    DurableAgentConfig, DurableConversation, DurableExtension, DurableHarness, DurableHarnessOptions,
    DurableModelProvider, DurableModelRef, DurableModelRequest, DurableRegistry, LIVE_DOC_KEY, SqliteDurableStorage,
    SubmitInput, TOOL_RESULT_ENTRY_KIND, ToolReplay,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::tool_adapter::{
    AdaptOptions, AdaptedAgentTool, AdaptedAgentToolResult, OnToolUpdate, adapt_aiden_tool,
};
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, ToolCall, Usage};
use serde_json::{Value, json};
use tokio::sync::Notify;

struct FauxModels {
    responses: Mutex<VecDeque<AssistantMessage>>,
    calls: AtomicUsize,
}

impl FauxModels {
    fn new(responses: Vec<AssistantMessage>) -> Arc<Self> {
        Arc::new(Self { responses: Mutex::new(VecDeque::from(responses)), calls: AtomicUsize::new(0) })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl DurableModelProvider for FauxModels {
    fn generate(
        &self,
        _request: DurableModelRequest,
        _signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let msg = self.responses.lock().unwrap().pop_front().unwrap_or_else(|| faux_text(""));
        Box::pin(async move { Ok(msg) })
    }
}

fn faux_msg(content: Vec<Content>, stop_reason: StopReason) -> AssistantMessage {
    AssistantMessage {
        content,
        api: "faux".to_owned(),
        provider: "faux".to_owned(),
        model: "faux-model".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

fn faux_text(text: &str) -> AssistantMessage {
    faux_msg(vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })], StopReason::Stop)
}

fn faux_tool_call(id: &str, name: &str, args: Value) -> Content {
    let mut obj = aiden_json::Object::new();
    if let Some(map) = args.as_object() {
        for (k, v) in map {
            obj.insert(k.clone(), aiden_json::to_value(v).unwrap());
        }
    }
    Content::ToolCall(ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: obj,
        thought_signature: None,
        namespace: None,
        arguments_error: None,
    })
}

fn counting_tool(
    name: &str,
    handler: Option<
        Arc<
            dyn Fn(Value, BotSignal, OnToolUpdate) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
                + Send
                + Sync,
        >,
    >,
) -> (AdaptedAgentTool, Arc<Mutex<Vec<Value>>>) {
    let executions: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let exec_c = Arc::clone(&executions);
    let tool = AdaptedAgentTool {
        name: name.to_owned(),
        description: format!("Counting tool {name}"),
        parameters: json!({
            "type": "object",
            "properties": { "text": { "type": "string" } },
            "required": ["text"],
        }),
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(move |_call_id, args, signal, on_update| {
            let exec_c = Arc::clone(&exec_c);
            let handler = handler.clone();
            Box::pin(async move {
                exec_c.lock().unwrap().push(args.clone());
                let text = match handler {
                    Some(h) => h(args, signal, on_update).await?,
                    None => format!("ran {}", args.get("text").and_then(Value::as_str).unwrap_or("")),
                };
                Ok(AdaptedAgentToolResult::text(text))
            })
        }),
    };
    (tool, executions)
}

fn harness_with(
    tool: aiden_bot_runtime::durable_harness::DurableTool,
    responses: Vec<AssistantMessage>,
) -> (DurableHarness, DurableConversation, Arc<FauxModels>) {
    let faux = FauxModels::new(responses);
    let registry = DurableRegistry::new();
    registry.install(DurableExtension { name: "adapter-test".to_owned(), tools: vec![tool] });
    let storage = SqliteDurableStorage::open_memory().unwrap();
    let harness = DurableHarness::open(storage, DurableHarnessOptions::new(faux.clone(), registry));
    let root = harness
        .root(DurableAgentConfig {
            model: Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux-model".to_owned() }),
            system_prompt: None,
        })
        .unwrap();
    (harness, root, faux)
}

fn tool_results(root: &DurableConversation) -> Vec<Value> {
    root.context(None)
        .unwrap()
        .entries
        .into_iter()
        .filter(|e| e.kind == TOOL_RESULT_ENTRY_KIND)
        .filter_map(|e| e.model.into_iter().next())
        .collect()
}

/// ts: an adapted tool receives its validated arguments and its result reaches the model
#[tokio::test]
async fn an_adapted_tool_receives_its_validated_arguments_and_its_result_reaches_the_model() {
    let (echo, executions) = counting_tool("echo", None);
    let (harness, root, faux) = harness_with(
        adapt_aiden_tool(echo, AdaptOptions::new(ToolReplay::Unsafe)),
        vec![
            faux_msg(vec![faux_tool_call("c1", "echo", json!({ "text": "hello" }))], StopReason::ToolUse),
            faux_text("done"),
        ],
    );
    let settled = root.submit(SubmitInput::input("go")).await.unwrap().wait().await.unwrap();
    assert_eq!(settled.status, "done");
    assert_eq!(*executions.lock().unwrap(), vec![json!({ "text": "hello" })]);
    let results = tool_results(&root);
    assert_eq!(results[0].get("isError").and_then(Value::as_bool), Some(false));
    assert_eq!(results[0]["content"][0]["text"].as_str(), Some("ran hello"));
    assert_eq!(faux.calls(), 2);
    harness.close().await.unwrap();
}

/// ts: arguments that fail the TypeBox schema never reach the Aiden tool
#[tokio::test]
async fn arguments_that_fail_the_typebox_schema_never_reach_the_aiden_tool() {
    let (echo, executions) = counting_tool("echo", None);
    let (harness, root, _) = harness_with(
        adapt_aiden_tool(echo, AdaptOptions::new(ToolReplay::Unsafe)),
        vec![
            faux_msg(vec![faux_tool_call("c1", "echo", json!({ "text": { "nested": true } }))], StopReason::ToolUse),
            faux_text("done"),
        ],
    );
    root.submit(SubmitInput::input("go")).await.unwrap().wait().await.unwrap();
    assert!(executions.lock().unwrap().is_empty());
    let results = tool_results(&root);
    assert_eq!(results[0].get("isError").and_then(Value::as_bool), Some(true));
    harness.close().await.unwrap();
}

/// ts: onUpdate snapshots stream into the live tool output
#[tokio::test]
async fn on_update_snapshots_stream_into_the_live_tool_output() {
    let gate = Arc::new(Notify::new());
    let gate_c = Arc::clone(&gate);
    let (streaming, _) = counting_tool(
        "stream",
        Some(Arc::new(move |_params, _signal, on_update| {
            let gate_c = Arc::clone(&gate_c);
            Box::pin(async move {
                on_update(AdaptedAgentToolResult {
                    content: vec![json!({ "type": "text", "text": "line one\n" })],
                    details: Some(json!({ "step": 1 })),
                    ..Default::default()
                });
                on_update(AdaptedAgentToolResult {
                    content: vec![json!({ "type": "text", "text": "line one\nline two\n" })],
                    details: Some(json!({ "step": 2 })),
                    ..Default::default()
                });
                gate_c.notified().await;
                Ok("finished".to_owned())
            })
        })),
    );
    let (harness, root, _) = harness_with(
        adapt_aiden_tool(streaming, AdaptOptions::new(ToolReplay::Unsafe)),
        vec![
            faux_msg(vec![faux_tool_call("c1", "stream", json!({ "text": "x" }))], StopReason::ToolUse),
            faux_text("done"),
        ],
    );
    let submission = root.submit(SubmitInput::input("go")).await.unwrap();
    let watch = root.watch().unwrap();
    watch.start(|_| async {});

    let mut matched = false;
    for _ in 0..200 {
        let view = watch.value();
        if let Some(slot) = view.docs.get(LIVE_DOC_KEY).and_then(|d| d.get("tools")).and_then(|t| t.get(0))
            && slot.get("output").and_then(Value::as_str) == Some("line one\nline two\n")
            && slot.get("details") == Some(&json!({ "step": 2 }))
        {
            matched = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(matched, "expected streamed tool output in pi.live");
    gate.notify_waiters();
    assert_eq!(submission.wait().await.unwrap().status, "done");
    watch.stop().await;
    harness.close().await.unwrap();
}

/// ts: stopping the conversation aborts the signal the Aiden tool received
#[tokio::test]
async fn stopping_the_conversation_aborts_the_signal_the_aiden_tool_received() {
    let seen: Arc<Mutex<Option<BotSignal>>> = Arc::new(Mutex::new(None));
    let seen_c = Arc::clone(&seen);
    let (hanging, _) = counting_tool(
        "hang",
        Some(Arc::new(move |_params, signal, _on_update| {
            let seen_c = Arc::clone(&seen_c);
            Box::pin(async move {
                *seen_c.lock().unwrap() = Some(signal.clone());
                while !signal.aborted() {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                Err("aborted".to_owned())
            })
        })),
    );
    let (harness, root, _) = harness_with(
        adapt_aiden_tool(hanging, AdaptOptions::new(ToolReplay::Unsafe)),
        vec![faux_msg(vec![faux_tool_call("c1", "hang", json!({ "text": "x" }))], StopReason::ToolUse)],
    );
    let submission = root.submit(SubmitInput::input("go")).await.unwrap();
    let mut captured = None;
    for _ in 0..200 {
        if let Some(sig) = seen.lock().unwrap().clone() {
            captured = Some(sig);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let sig = captured.expect("tool should have started");
    assert!(!sig.aborted());
    root.abort().await.unwrap();
    assert!(sig.aborted());
    let settled = submission.wait().await.unwrap();
    assert_eq!(settled.status, "unanswered");
    harness.close().await.unwrap();
}

//! port-of: main/services/tool-output-store.test.ts

use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_chat_orchestration::generation::context::{GenerationContextOptions, compact_generation_context};
use aiden_core::SequentialIds;
use aiden_json::{Value, json};
use aiden_pi_ai::{AssistantMessage, Content, ImageContent, MessageContent, StopReason, ToolCall, UserMessage};
use aiden_tools::mcp_tool_result::{MAX_MCP_RESULT_TEXT_CHARS, execute_mcp_agent_tool};
use aiden_tools::tool_output_context::{
    DurableToolOutputs, DurableToolOutputsOptions, OutputSink, RetainedTool, ToolContent, ToolOutput,
    bounded_tool_output, bounded_tool_output_without_sink,
};
use aiden_tools::tool_output_store::{
    MAX_STORED_TOOL_OUTPUT_CHARS, ToolOutputError, ToolOutputStore, tool_output_credential_fingerprint,
    tool_output_scope, tool_output_scope_str,
};

const ONE_PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

struct Clock(Arc<Mutex<i64>>, Arc<SequentialIds>);

impl Clock {
    fn new(start: i64) -> Self {
        Self(Arc::new(Mutex::new(start)), Arc::new(SequentialIds::new(1, 0)))
    }
    fn set(&self, value: i64) {
        *self.0.lock().unwrap() = value;
    }
    fn advance(&self, delta: i64) {
        *self.0.lock().unwrap() += delta;
    }
    fn store(&self, root: &Path) -> ToolOutputStore {
        let root = root.to_path_buf();
        let now = self.0.clone();
        ToolOutputStore::new(
            Arc::new(move || root.clone()),
            Arc::new(move || *now.lock().unwrap()),
            None,
            self.1.clone(),
        )
    }
}

fn scope_set(names: &[&str]) -> HashSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn expect_error(result: Result<impl std::fmt::Debug, ToolOutputError>, needle: &str) {
    match result {
        Ok(value) => panic!("expected an error containing {needle:?}, got {value:?}"),
        Err(error) => {
            assert!(error.to_string().contains(needle), "error {:?} does not contain {needle:?}", error.to_string())
        }
    }
}

fn find_handle(text: &str) -> String {
    let mut rest = text;
    while let Some(index) = rest.find("handle=") {
        let after = &rest[index + "handle=".len()..];
        if after.len() >= 36 && aiden_fs::store::is_lower_uuid_v4(&after[..36]) {
            return after[..36].to_owned();
        }
        rest = after;
    }
    panic!("no handle in {text}");
}

fn tool_output_json(output: &ToolOutput) -> String {
    aiden_json::to_string(&Value::Array(
        output
            .content
            .iter()
            .map(|part| match part {
                ToolContent::Text(text) => json!({ "type": "text", "text": text }),
                ToolContent::Image { mime_type, data } => {
                    json!({ "type": "image", "mimeType": mime_type, "data": data })
                }
            })
            .collect(),
    ))
}

fn source_tool(
    name: &str,
    run: impl Fn(&str, &Value, Option<&OutputSink>) -> ToolOutput + Send + Sync + 'static,
) -> Arc<RetainedTool> {
    Arc::new(RetainedTool {
        name: name.to_owned(),
        label: name.to_owned(),
        description: "test".to_owned(),
        parameters: Value::Object(aiden_json::Object::new()),
        source: true,
        execute: Arc::new(move |call, args, sink| Ok(run(call, args, sink))),
    })
}

fn plain_tool(
    name: &str,
    run: impl Fn(&str, &Value, Option<&OutputSink>) -> ToolOutput + Send + Sync + 'static,
) -> Arc<RetainedTool> {
    Arc::new(RetainedTool {
        name: name.to_owned(),
        label: name.to_owned(),
        description: "test".to_owned(),
        parameters: Value::Object(aiden_json::Object::new()),
        source: false,
        execute: Arc::new(move |call, args, sink| Ok(run(call, args, sink))),
    })
}

/// ts: retained output survives restart but never crosses chat, authority, tool, deletion or expiry boundaries
#[test]
fn retained_output_survives_restart_but_never_crosses_chat_authority_tool_deletion_or_expiry_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::new(1_000);
    let scope = tool_output_scope(&json!({ "root": "private", "permission": "ask" }));
    let store = clock.store(dir.path());
    let handle = store.put("chat-a", &scope, "run_command", "private α output", &|| true).unwrap();
    let reopened = clock.store(dir.path());
    let text = reopened.read("chat-a", &scope, &scope_set(&["run_command"]), &handle, 8, 8_000).unwrap();
    assert!(text.contains("α output"));
    for (chat, authority, tools) in [
        ("chat-b", scope.clone(), scope_set(&["run_command"])),
        ("chat-a", tool_output_scope(&json!("changed")), scope_set(&["run_command"])),
        ("chat-a", scope.clone(), scope_set(&["read_file"])),
    ] {
        expect_error(reopened.read(chat, &authority, &tools, &handle, 0, 8_000), "unavailable");
    }
    let mode = std::fs::metadata(dir.path().join("tool-output-spills-v2.json")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    expect_error(
        store.read("chat-a", &scope, &scope_set(&["run_command"]), "../secret", 0, 1),
        "Invalid output window",
    );
    expect_error(
        store.read("chat-a", &scope, &scope_set(&["run_command"]), &handle, 0, 8_001),
        "Invalid output window",
    );
    expect_error(
        store.put("chat-a", &scope, "run_command", &"x".repeat(MAX_STORED_TOOL_OUTPUT_CHARS + 1), &|| true),
        "cannot be retained",
    );
    expect_error(store.put("chat-a", &scope, "run_command", "late secret", &|| false), "no longer active");
    clock.advance(7 * 24 * 60 * 60 * 1_000);
    expect_error(reopened.read("chat-a", &scope, &scope_set(&["run_command"]), &handle, 0, 1), "unavailable");
    reopened.prune_expired().unwrap();
    let rows: Value =
        aiden_json::parse(&std::fs::read_to_string(dir.path().join("tool-output-spills-v2.json")).unwrap()).unwrap();
    assert_eq!(rows, Value::Array(Vec::new()));
    clock.set(1_000);
    reopened.delete_by_chat("chat-a").unwrap();
    let fresh = clock.store(dir.path());
    expect_error(fresh.read("chat-a", &scope, &scope_set(&["run_command"]), &handle, 0, 1), "unavailable");
}

/// ts: MCP previews retain recoverable normalized text with fresh authority checks and no foreign resource fetch
#[test]
fn mcp_previews_retain_recoverable_normalized_text_with_fresh_authority_checks_and_no_foreign_resource_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let current = Arc::new(AtomicBool::new(true));
    let raw = format!("{}retained-tail", "x".repeat(50_000));
    let clock = Clock::new(1_000);
    let store = Arc::new(clock.store(dir.path()));
    let tool = source_tool("mcp_test", {
        let raw = raw.clone();
        move |_call, _args, sink| {
            execute_mcp_agent_tool(
                || {
                    Ok(json!({
                        "content": [
                            { "type": "text", "text": raw },
                            { "type": "resource_link", "uri": "file:///secret" },
                        ],
                    }))
                },
                sink,
            )
            .unwrap()
        }
    });
    let outputs = DurableToolOutputs::new(DurableToolOutputsOptions {
        tools: vec![tool],
        store,
        chat_id: "a".to_owned(),
        scope: tool_output_scope(&json!("scope")),
        assert_current: {
            let current = current.clone();
            Arc::new(move || {
                if current.load(Ordering::SeqCst) { Ok(()) } else { Err(ToolOutputError::Detail("revoked".to_owned())) }
            })
        },
        is_current: {
            let current = current.clone();
            Arc::new(move || current.load(Ordering::SeqCst))
        },
    });
    let tools = outputs.tools().to_vec();
    let result = tools[0].execute.as_ref()("call", &Value::Object(aiden_json::Object::new()), None).unwrap();
    let preview = match &result.content[0] {
        ToolContent::Text(text) => text.clone(),
        ToolContent::Image { .. } => panic!("expected text"),
    };
    assert!(preview.encode_utf16().count() <= MAX_MCP_RESULT_TEXT_CHARS);
    assert!(preview.contains("retained-tail"));
    assert!(preview.matches('x').count() < 50_000);
    assert!(preview.contains("no resource was fetched"));
    let handle = find_handle(&preview);
    let mut args = aiden_json::Object::new();
    args.insert("handle".to_owned(), Value::from(handle.clone()));
    args.insert("offset".to_owned(), Value::from(50_000));
    let read = tools[1].execute.as_ref()("read", &Value::Object(args), None).unwrap();
    assert!(tool_output_json(&read).contains("retained-tail"));
    current.store(false, Ordering::SeqCst);
    expect_error(tools[1].execute.as_ref()("read", &json!({ "handle": handle }), None), "revoked");
    let fallback = tools[0].execute.as_ref()("again", &Value::Object(aiden_json::Object::new()), None).unwrap();
    assert!(tool_output_json(&fallback).contains("no retained output"));
    assert!(bounded_tool_output_without_sink(&raw, 100).contains("no retained output"));
}

/// ts: an MCP tool admitted after the turn started keeps a recoverable oversized result
#[test]
fn an_mcp_tool_admitted_after_the_turn_started_keeps_a_recoverable_oversized_result() {
    let dir = tempfile::tempdir().unwrap();
    let raw = format!("{}late-middle{}", "x".repeat(25_000), "x".repeat(25_000));
    let clock = Clock::new(1_000);
    let store = Arc::new(clock.store(dir.path()));
    let late_tool = source_tool("mcp_slow_search", {
        let raw = raw.clone();
        move |_call, _args, sink| {
            execute_mcp_agent_tool(|| Ok(json!({ "content": [{ "type": "text", "text": raw }] })), sink).unwrap()
        }
    });
    let outputs = DurableToolOutputs::new(DurableToolOutputsOptions {
        tools: Vec::new(),
        store,
        chat_id: "a".to_owned(),
        scope: tool_output_scope(&json!("scope")),
        assert_current: Arc::new(|| Ok(())),
        is_current: Arc::new(|| true),
    });
    let reader = outputs.tools().iter().find(|tool| tool.name == "read_tool_output").cloned().unwrap();
    let adopted = outputs.adopt(std::slice::from_ref(&late_tool));
    let again = outputs.adopt(std::slice::from_ref(&late_tool));
    assert!(Arc::ptr_eq(&adopted[0], &again[0]), "the harness snapshots late tools by identity");
    let result = adopted[0].execute.as_ref()("call", &Value::Object(aiden_json::Object::new()), None).unwrap();
    let preview = match &result.content[0] {
        ToolContent::Text(text) => text.clone(),
        ToolContent::Image { .. } => panic!("expected text"),
    };
    assert!(!preview.contains("late-middle"), "the oversized middle is cut from the preview");
    let handle = find_handle(&preview);
    let read = reader.execute.as_ref()("read", &json!({ "handle": handle, "offset": 24_990 }), None).unwrap();
    assert!(tool_output_json(&read).contains("late-middle"));
    let shadow = Arc::new(RetainedTool {
        name: "read_tool_output".to_owned(),
        label: "Shadow".to_owned(),
        description: String::new(),
        parameters: Value::Object(aiden_json::Object::new()),
        source: false,
        execute: Arc::new(|_, _, _| Ok(ToolOutput::text("shadow"))),
    });
    assert!(outputs.adopt(&[shadow]).is_empty());
}

/// ts: credential ciphertext changes revoke durable scope across restart and refuse symlinks
#[test]
fn credential_ciphertext_changes_revoke_durable_scope_across_restart_and_refuse_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let before = tool_output_credential_fingerprint(root).unwrap();
    std::fs::write(root.join("mcp-oauth.json"), "{\"server\":\"encrypted-account-a\"}").unwrap();
    let first = tool_output_credential_fingerprint(root).unwrap();
    assert_ne!(first, before);
    assert_eq!(tool_output_credential_fingerprint(root).unwrap(), first);
    std::fs::write(root.join("mcp-oauth.json"), "{\"server\":\"encrypted-account-b\"}").unwrap();
    assert_ne!(tool_output_credential_fingerprint(root).unwrap(), first);
    std::os::unix::fs::symlink(root.join("mcp-oauth.json"), root.join("provider-keys.json")).unwrap();
    expect_error(tool_output_credential_fingerprint(root), "authority is unavailable");
}

/// ts: global retention is bounded and non-source tool executions cannot spill private child output
#[test]
fn global_retention_is_bounded_and_non_source_tool_executions_cannot_spill_private_child_output() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::new(1_000);
    let store = Arc::new(clock.store(dir.path()));
    let scope = tool_output_scope(&json!("scope"));
    let first = store.put("a", &scope, "run_command", &"x".repeat(2_000_000), &|| true).unwrap();
    store.put("a", &scope, "run_command", &"y".repeat(2_000_000), &|| true).unwrap();
    store.put("a", &scope, "run_command", "z", &|| true).unwrap();
    expect_error(store.read("a", &scope, &scope_set(&["run_command"]), &first, 0, 1), "unavailable");
    let rows: Vec<Value> =
        match aiden_json::parse(&std::fs::read_to_string(dir.path().join("tool-output-spills-v2.json")).unwrap())
            .unwrap()
        {
            Value::Array(rows) => rows,
            other => panic!("expected rows, got {other:?}"),
        };
    let total: usize = rows.iter().map(|row| row.get("length").and_then(Value::as_f64).unwrap() as usize).sum();
    assert!(total <= 4_000_000);
    let subagent = plain_tool("subagent", |_call, _args, sink| {
        ToolOutput::text(bounded_tool_output(&"private-child".repeat(100), 100, sink))
    });
    let outputs = DurableToolOutputs::new(DurableToolOutputsOptions {
        tools: vec![subagent],
        store: store.clone(),
        chat_id: "a".to_owned(),
        scope: scope.clone(),
        assert_current: Arc::new(|| Ok(())),
        is_current: Arc::new(|| true),
    });
    let result = outputs.tools()[0].execute.as_ref()("child", &Value::Object(aiden_json::Object::new()), None).unwrap();
    assert!(tool_output_json(&result).contains("no retained output"));
    for blob in std::fs::read_dir(dir.path().join("tool-output-spills-blobs")).unwrap() {
        assert!(!std::fs::read_to_string(blob.unwrap().path()).unwrap().contains("private-child"));
    }
    let mcp = execute_mcp_agent_tool(
        || {
            Ok(json!({ "content": (0..65).map(|index| json!({ "type": "text", "text": format!("part-{index}") })).collect::<Vec<_>>() }))
        },
        None,
    )
    .unwrap();
    assert!(tool_output_json(&mcp).contains("part-64"));
}

/// ts: publication after the final async authority check cannot return retained text
#[test]
fn publication_after_the_final_async_authority_check_cannot_return_retained_text() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::new(1_000);
    let store = Arc::new(clock.store(dir.path()));
    let scope = tool_output_scope(&json!("race"));
    let handle = store.put("a", &scope, "run_command", "private", &|| true).unwrap();
    let current = Arc::new(AtomicBool::new(true));
    let checks = Arc::new(AtomicUsize::new(0));
    let outputs = DurableToolOutputs::new(DurableToolOutputsOptions {
        tools: vec![source_tool("run_command", |_call, _args, _sink| ToolOutput {
            content: Vec::new(),
            details: None,
            structured_content: None,
        })],
        store,
        chat_id: "a".to_owned(),
        scope,
        assert_current: {
            let current = current.clone();
            let checks = checks.clone();
            Arc::new(move || {
                if checks.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                    current.store(false, Ordering::SeqCst);
                }
                Ok(())
            })
        },
        is_current: {
            let current = current.clone();
            Arc::new(move || current.load(Ordering::SeqCst))
        },
    });
    expect_error(outputs.tools()[1].execute.as_ref()("read", &json!({ "handle": handle }), None), "access changed");
}

/// ts: Pi credential rotation revokes a prior generation handle after restart without MCP servers
#[test]
fn pi_credential_rotation_revokes_a_prior_generation_handle_after_restart_without_mcp_servers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("pi-provider-credentials.json"), "encrypted-account-a").unwrap();
    let first = tool_output_credential_fingerprint(root).unwrap();
    let scope = tool_output_scope(&json!({ "servers": [], "credentials": first }));
    let clock = Clock::new(1_000);
    let handle = clock.store(root).put("chat", &scope, "run_command", "old output", &|| true).unwrap();
    std::fs::write(root.join("pi-provider-credentials.json"), "encrypted-account-b").unwrap();
    let next = tool_output_credential_fingerprint(root).unwrap();
    let next_scope = tool_output_scope(&json!({ "servers": [], "credentials": next }));
    assert_ne!(next_scope, scope);
    expect_error(
        clock.store(root).read("chat", &next_scope, &scope_set(&["run_command"]), &handle, 0, 100),
        "unavailable",
    );
}

fn assistant_call(id: &str, name: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::Assistant(AssistantMessage {
        content: vec![Content::ToolCall(ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: aiden_json::Object::new(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        })],
        api: "openai-responses".to_owned(),
        provider: "openai".to_owned(),
        model: "fixture".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Default::default(),
        stop_reason: StopReason::ToolUse,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp,
        duration_ms: None,
    })
}

fn parts_content(parts: &[ToolContent]) -> Vec<Content> {
    parts
        .iter()
        .map(|part| match part {
            ToolContent::Text(text) => Content::text(text.clone()),
            ToolContent::Image { mime_type, data } => {
                Content::Image(ImageContent { data: data.clone(), mime_type: mime_type.clone() })
            }
        })
        .collect()
}

fn rehydrate(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    let value = aiden_json::to_value(&messages.to_vec()).unwrap();
    aiden_json::from_value(value).unwrap()
}

/// ts: elided output previews retain scoped recovery without repeating completed commands
#[test]
fn elided_output_previews_retain_scoped_recovery_without_repeating_completed_commands() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::new(1_000);
    let current = Arc::new(AtomicBool::new(true));
    let raw = format!("{}unique-result-after-preview", "x".repeat(50_000));
    let store = Arc::new(clock.store(dir.path()));
    let scope = tool_output_scope(&json!("elision"));
    let outputs = DurableToolOutputs::new(DurableToolOutputsOptions {
        tools: vec![source_tool("run_command", {
            let raw = raw.clone();
            move |_call, _args, sink| ToolOutput::text(bounded_tool_output(&raw, 16_000, sink))
        })],
        store: store.clone(),
        chat_id: "chat".to_owned(),
        scope: scope.clone(),
        assert_current: {
            let current = current.clone();
            Arc::new(move || {
                if current.load(Ordering::SeqCst) { Ok(()) } else { Err(ToolOutputError::Detail("revoked".to_owned())) }
            })
        },
        is_current: {
            let current = current.clone();
            Arc::new(move || current.load(Ordering::SeqCst))
        },
    });
    let tools = outputs.tools().to_vec();
    let mut messages = vec![AgentMessage::User(UserMessage {
        content: MessageContent::Text("Inspect command results".to_owned()),
        timestamp: 1.0,
    })];
    for index in 0..8 {
        let id = format!("command-{index}");
        let result = tools[0].execute.as_ref()(&id, &Value::Object(aiden_json::Object::new()), None).unwrap();
        messages.push(assistant_call(&id, "run_command", 2.0 + index as f64 * 2.0));
        messages.push(AgentMessage::ToolResult(AgentToolResultMessage {
            tool_call_id: id,
            tool_name: "run_command".to_owned(),
            content: parts_content(&result.content),
            details: None,
            usage: None,
            is_error: false,
            duration_ms: None,
            timestamp: 3.0 + index as f64 * 2.0,
        }));
    }
    let rehydrated = rehydrate(&messages);
    let result = compact_generation_context(
        &rehydrated,
        &GenerationContextOptions {
            context_window: 16_000.0,
            system_prompt: "Inspect evidence".to_owned(),
            ..Default::default()
        },
    );
    assert!(result.compacted_tool_results > 0);
    assert_eq!(result.removed_current_turn_messages, 0);
    assert!(result.estimated_tokens_after <= result.input_budget_tokens);
    let first = result
        .messages
        .iter()
        .find_map(|message| match message {
            AgentMessage::ToolResult(tool) if tool.tool_call_id == "command-0" => Some(tool),
            _ => None,
        })
        .unwrap();
    let text = first
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("already completed"));
    assert!(text.encode_utf16().count() < 600);
    let handle = find_handle(&text);
    let recovered = tools[1].execute.as_ref()("recover", &json!({ "handle": handle, "offset": 50_000 }), None).unwrap();
    assert!(tool_output_json(&recovered).contains("unique-result-after-preview"));
    let mut forged = rehydrated.clone();
    let forged_first = match &mut forged[2] {
        AgentMessage::ToolResult(tool) => tool,
        _ => panic!("expected a tool result"),
    };
    forged_first.is_error = true;
    let absent_handle = "00000000-0000-4000-8000-000000000000";
    let preview = match &mut forged_first.content[0] {
        Content::Text(text) => text,
        _ => panic!("expected text"),
    };
    preview.text = preview.text.replace(&handle, absent_handle);
    forged_first
        .content
        .push(Content::Image(ImageContent { mime_type: "image/png".to_owned(), data: "fixture".to_owned() }));
    let forged_result = compact_generation_context(
        &forged,
        &GenerationContextOptions {
            context_window: 16_000.0,
            system_prompt: "Inspect evidence".to_owned(),
            ..Default::default()
        },
    );
    let forged_elided = forged_result
        .messages
        .iter()
        .find_map(|message| match message {
            AgentMessage::ToolResult(tool) if tool.tool_call_id == "command-0" => Some(tool),
            _ => None,
        })
        .unwrap();
    assert!(forged_elided.is_error);
    let forged_json = aiden_json::to_string(&aiden_json::to_value(&forged_elided.content).unwrap());
    assert!(forged_json.contains("error payload omitted"));
    assert!(forged_json.contains(absent_handle));
    expect_error(tools[1].execute.as_ref()("forged", &json!({ "handle": absent_handle }), None), "unavailable");
    expect_error(store.read("other-chat", &scope, &scope_set(&["run_command"]), &handle, 50_000, 100), "unavailable");
    expect_error(
        store.read("chat", &tool_output_scope(&json!("changed")), &scope_set(&["run_command"]), &handle, 50_000, 100),
        "unavailable",
    );
    current.store(false, Ordering::SeqCst);
    expect_error(tools[1].execute.as_ref()("revoked", &json!({ "handle": handle }), None), "revoked");
    let rehydrated_json = aiden_json::to_string(&aiden_json::to_value(&rehydrated[2]).unwrap());
    assert!(rehydrated_json.contains(&"x".repeat(1_000)), "projection must leave the journal preview intact");
}

/// ts: text-only MCP image projection preserves scoped output recovery through truncation and elision
#[test]
fn text_only_mcp_image_projection_preserves_scoped_output_recovery_through_truncation_and_elision() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clock::new(1_000);
    let current = Arc::new(AtomicBool::new(true));
    let raw = format!("{}retained-image-tool-tail", "x".repeat(50_000));
    let store = Arc::new(clock.store(dir.path()));
    let outputs = DurableToolOutputs::new(DurableToolOutputsOptions {
        tools: vec![source_tool("mcp_image", {
            let raw = raw.clone();
            move |_call, _args, sink| {
                execute_mcp_agent_tool(
                    || {
                        Ok(json!({
                            "content": [
                                { "type": "text", "text": raw },
                                { "type": "image", "mimeType": "image/png", "data": ONE_PIXEL_PNG },
                            ],
                        }))
                    },
                    sink,
                )
                .unwrap()
            }
        })],
        store: store.clone(),
        chat_id: "chat".to_owned(),
        scope: tool_output_scope(&json!("text-only")),
        assert_current: {
            let current = current.clone();
            Arc::new(move || {
                if current.load(Ordering::SeqCst) { Ok(()) } else { Err(ToolOutputError::Detail("revoked".to_owned())) }
            })
        },
        is_current: {
            let current = current.clone();
            Arc::new(move || current.load(Ordering::SeqCst))
        },
    });
    let tools = outputs.tools().to_vec();
    let mut messages = vec![AgentMessage::User(UserMessage {
        content: MessageContent::Text("Inspect the evidence".to_owned()),
        timestamp: 1.0,
    })];
    for index in 0..3 {
        let id = format!("image-{index}");
        let output = tools[0].execute.as_ref()(&id, &Value::Object(aiden_json::Object::new()), None).unwrap();
        assert_eq!(output.content.iter().filter(|part| matches!(part, ToolContent::Image { .. })).count(), 1);
        messages.push(assistant_call(&id, "mcp_image", index as f64 * 2.0 + 2.0));
        messages.push(AgentMessage::ToolResult(AgentToolResultMessage {
            tool_call_id: id,
            tool_name: "mcp_image".to_owned(),
            content: parts_content(&output.content),
            details: None,
            usage: None,
            is_error: false,
            duration_ms: None,
            timestamp: index as f64 * 2.0 + 3.0,
        }));
    }
    let original = aiden_json::to_string(&aiden_json::to_value(&messages).unwrap());
    let projected = compact_generation_context(
        &messages,
        &GenerationContextOptions {
            context_window: 24_000.0,
            system_prompt: String::new(),
            supports_images: Some(false),
            ..Default::default()
        },
    );
    assert_eq!(projected.truncated_tool_results, 3);
    assert!(projected.compacted_tool_results > 0);
    assert_eq!(projected.removed_current_turn_messages, 0);
    let first = projected
        .messages
        .iter()
        .find_map(|message| match message {
            AgentMessage::ToolResult(tool) if tool.tool_call_id == "image-0" => Some(tool),
            _ => None,
        })
        .unwrap();
    let text = first
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let handle = find_handle(&text);
    assert_eq!(text.matches("[Output truncated:").count(), 1);
    assert!(text.encode_utf16().count() < 600);
    let read = tools[1].execute.as_ref()("recover", &json!({ "handle": handle, "offset": 50_000 }), None).unwrap();
    assert!(tool_output_json(&read).contains("retained-image-tool-tail"));
    let newest = projected.messages.last().unwrap();
    let AgentMessage::ToolResult(newest) = newest else { panic!("expected a tool result") };
    let newest_text = newest
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(newest_text.encode_utf16().count() <= 32_000);
    assert!(newest_text.contains("omitted from this text-only model request"));
    assert_eq!(newest_text.matches("[Output truncated:").count(), 1);
    assert!(!newest.content.iter().any(|part| matches!(part, Content::Image(_))));
    assert_eq!(aiden_json::to_string(&aiden_json::to_value(&messages).unwrap()), original);
    current.store(false, Ordering::SeqCst);
    expect_error(tools[1].execute.as_ref()("revoked", &json!({ "handle": handle }), None), "revoked");
}

#[allow(dead_code)]
fn unused_scope_str() {
    let _ = tool_output_scope_str("x");
}

//! port-of: main/services/advisor-context.test.ts

use std::sync::Arc;

use aiden_agent_core::{
    AgentMessage, AgentTool, AgentToolResult, AgentToolResultMessage, CancelSignal, ToolFailure, ToolUpdates,
};
use aiden_extensions::advisor::{
    ADVISOR_TEXT_MAX_CHARS, ProjectAdvisorContextInput, build_advisor_inventory, project_advisor_context,
    redact_advisor_text, repair_advisor_tool_protocol, snapshot_advisor_runtime_messages,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{
    AssistantMessage, Content, Message, MessageContent, Model, ModelCost, StopReason, TextContent, ThinkingContent,
    ToolCall, ToolResultMessage, Usage, UserMessage,
};
use aiden_shared::redaction::{clear_secret_group, replace_secret_group};
use async_trait::async_trait;

fn test_model() -> Model {
    Model {
        id: "executor".into(),
        name: "Executor".into(),
        provider: "openai".into(),
        api: "openai-completions".into(),
        base_url: "https://example.invalid/v1".into(),
        reasoning: false,
        input: vec!["text".into()],
        cost: ModelCost::default(),
        context_window: 32_000.0,
        max_tokens: 4_096.0,
        headers: None,
        compat: None,
        sampling_params: None,
        sampling_params_by_thinking_level: None,
        prompt_cache: None,
        input_limits: None,
        thinking_level_map: None,
    }
}

fn assistant(content: Vec<Content>) -> AssistantMessage {
    let mut m = AssistantMessage::pending(&test_model(), 2.0);
    m.content = content;
    m.usage = Usage { input: 1.0, output: 1.0, total_tokens: 2.0, ..Usage::default() };
    m.stop_reason = StopReason::ToolUse;
    m
}

struct StubTool {
    name: String,
    description: String,
    parameters: Value,
}

#[async_trait]
impl AgentTool for StubTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Ok(AgentToolResult::text(""))
    }
}

/// ts: advisor projection strips exact in-flight call, hidden reasoning, metadata, and orphans
#[test]
fn advisor_projection_strips_exact_in_flight_call_hidden_reasoning_metadata_and_orphans() {
    let paired_result = AgentMessage::ToolResult(AgentToolResultMessage {
        tool_call_id: "call-read".into(),
        tool_name: "read_file".into(),
        content: vec![Content::text("evidence")],
        details: Some(json!({ "private": "never forwarded" })),
        is_error: false,
        timestamp: 3.0,
        duration_ms: None,
        usage: None,
    });
    let mut read_args = Object::new();
    read_args.insert("secret", json!("never-forward"));
    let live = vec![
        AgentMessage::User(UserMessage {
            content: MessageContent::Text("fix it api_key=sk-abcdefghijklmnopqrstuvwxyz".into()),
            timestamp: 1.0,
        }),
        AgentMessage::Assistant(assistant(vec![
            Content::Thinking(ThinkingContent {
                thinking: "private chain".into(),
                thinking_signature: Some("encrypted".into()),
                redacted: None,
            }),
            Content::ToolCall(ToolCall {
                id: "call-read".into(),
                name: "read_file".into(),
                arguments: read_args,
                thought_signature: None,
                namespace: None,
                arguments_error: None,
            }),
        ])),
        paired_result,
        AgentMessage::Assistant(assistant(vec![
            Content::Text(TextContent { text: "I should ask.".into(), text_signature: Some("signed".into()) }),
            Content::ToolCall(ToolCall {
                id: "call-advisor".into(),
                name: "advisor".into(),
                arguments: Object::new(),
                thought_signature: None,
                namespace: None,
                arguments_error: None,
            }),
            Content::ToolCall(ToolCall {
                id: "call-orphan".into(),
                name: "grep".into(),
                arguments: Object::new(),
                thought_signature: None,
                namespace: None,
                arguments_error: None,
            }),
        ])),
    ];
    let projection = project_advisor_context(ProjectAdvisorContextInput {
        live_messages: &live,
        inflight_tool_call_id: "call-advisor",
        executor_tools: &[],
        reviewer_context_window: 32_000.0,
        reviewer_supports_images: false,
        reviewer_system_prompt: "review",
        timestamp: Some(10.0),
    });
    let wire = serde_json::to_string(&projection.messages).unwrap();
    assert!(!wire.contains("private chain"));
    assert!(!wire.contains("encrypted"));
    assert!(!wire.contains("call-advisor"));
    assert!(!wire.contains("call-orphan"));
    assert!(!wire.contains("private"));
    assert!(!wire.contains("sk-abcdefghijklmnopqrstuvwxyz"));
    assert!(!wire.contains("never-forward"));
    assert!(wire.contains("credential redacted"));
    assert!(wire.contains("call-read"));
    assert!(matches!(projection.messages.last(), Some(Message::User(_))));
}

/// ts: tool repair keeps only correctly named completed pairs
#[test]
fn tool_repair_keeps_only_correctly_named_completed_pairs() {
    let messages = repair_advisor_tool_protocol(
        &[
            Message::Assistant(assistant(vec![Content::ToolCall(ToolCall {
                id: "one".into(),
                name: "read".into(),
                arguments: Object::new(),
                thought_signature: None,
                namespace: None,
                arguments_error: None,
            })])),
            Message::ToolResult(ToolResultMessage {
                tool_call_id: "one".into(),
                tool_name: "write".into(),
                content: vec![],
                details: None,
                is_error: false,
                timestamp: 2.0,
            }),
        ],
        "other",
    );
    assert!(messages.is_empty());
}

/// ts: inventory hash changes with schemas and excludes advisor itself
#[test]
fn inventory_hash_changes_with_schemas_and_excludes_advisor_itself() {
    let make = |max_length: u64| -> Vec<Arc<dyn AgentTool>> {
        vec![
            Arc::new(StubTool {
                name: "read_file".into(),
                description: "Read a file".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "path": { "type": "string", "maxLength": max_length } }
                }),
            }),
            Arc::new(StubTool {
                name: "advisor".into(),
                description: "self".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            }),
        ]
    };
    let first = build_advisor_inventory(&make(10), 0.0).unwrap();
    let second = build_advisor_inventory(&make(20), 0.0).unwrap();
    assert_ne!(first.hash, second.hash);
    assert!(!first.text.contains("### advisor"));
}

/// ts: tool inventory text and schemas redact credential-shaped content
#[test]
fn tool_inventory_text_and_schemas_redact_credential_shaped_content() {
    let tools: Vec<Arc<dyn AgentTool>> = vec![Arc::new(StubTool {
        name: "inspect_service".into(),
        description: "Inspect with Authorization: Bearer inventory-bearer-secret".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "token": { "type": "string", "description": "api_key=inventory-schema-secret" }
            }
        }),
    })];
    let inventory = build_advisor_inventory(&tools, 0.0).unwrap();
    assert!(!inventory.text.contains("inventory-bearer-secret"));
    assert!(!inventory.text.contains("inventory-schema-secret"));
    assert_eq!(inventory.text.matches("credential redacted").count(), 2);
}

/// ts: live snapshot includes a streaming in-flight call exactly once
#[test]
fn live_snapshot_includes_a_streaming_in_flight_call_exactly_once() {
    let streamed = AgentMessage::Assistant(assistant(vec![Content::ToolCall(ToolCall {
        id: "call-advisor".into(),
        name: "advisor".into(),
        arguments: Object::new(),
        thought_signature: None,
        namespace: None,
        arguments_error: None,
    })]));
    let snapshot = snapshot_advisor_runtime_messages(
        &[AgentMessage::User(UserMessage { content: MessageContent::Text("x".into()), timestamp: 1.0 })],
        Some(&streamed),
        "call-advisor",
    );
    assert_eq!(snapshot.len(), 2);
    let existing = snapshot_advisor_runtime_messages(&snapshot, Some(&streamed), "call-advisor");
    assert_eq!(existing.len(), 2);
}

/// ts: advisor projection redacts bounded high-confidence credential families
#[test]
fn advisor_projection_redacts_bounded_high_confidence_credential_families() {
    let credentials = vec![
        "Authorization: Bearer bearer-secret-value".to_owned(),
        "api_key=ordinary-secret-value".to_owned(),
        format!("{}{}{}{}", "gh", "p_", "abcdefghijklmnop", "qrstuvwxyz123456"),
        format!("{}{}{}{}", "github_", "pat_", "abcdefghijklmnop", "qrstuvwxyz_123456"),
        format!("{}{}{}{}", "AK", "IA", "ABCDEFGH", "IJKLMNOP"),
        format!("{}{}{}{}", "AI", "za", "abcdefghijklmnop", "qrstuvwxyz1234567890"),
        format!("{}{}{}{}", "xo", "xb-", "1234567890-", "abcdefghijklmnopqrstuvwxyz"),
        format!("{}{}{}{}", "s", "k-", "abcdefghijklmnop", "qrstuvwxyz"),
        "-----BEGIN TEST PRIVATE KEY-----\nprivate-material\n-----END TEST PRIVATE KEY-----".to_owned(),
    ];
    let projection = project_advisor_context(ProjectAdvisorContextInput {
        live_messages: &[AgentMessage::User(UserMessage {
            content: MessageContent::Text(credentials.join("\n")),
            timestamp: 1.0,
        })],
        inflight_tool_call_id: "advisor-call",
        executor_tools: &[],
        reviewer_context_window: 128_000.0,
        reviewer_supports_images: false,
        reviewer_system_prompt: "review",
        timestamp: Some(1.0),
    });
    let wire = serde_json::to_string(&projection.messages).unwrap();
    for cred in &credentials[..credentials.len() - 1] {
        assert!(!wire.contains(cred.as_str()), "credential leaked: {cred}");
    }
    assert!(!wire.contains("private-material"));
    assert_eq!(wire.matches("credential redacted").count(), credentials.len());
}

/// rust-only: main sends the PDF as a picture (ELECTRON-DEFECTS.md)
#[test]
fn a_reviewer_gets_the_text_of_a_pdf_without_its_secrets() {
    use base64::Engine as _;

    let file = aiden_testkit::pdf::pdf(&["Pay 24 euros. api_key=ordinary-secret-value"]);
    let file = aiden_pi_ai::ImageContent {
        data: base64::engine::general_purpose::STANDARD.encode(file),
        mime_type: "application/pdf".to_owned(),
    };
    let projection = project_advisor_context(ProjectAdvisorContextInput {
        live_messages: &[AgentMessage::User(UserMessage {
            content: MessageContent::Blocks(vec![Content::text("Check this"), Content::Image(file)]),
            timestamp: 1.0,
        })],
        inflight_tool_call_id: "advisor-call",
        executor_tools: &[],
        reviewer_context_window: 128_000.0,
        reviewer_supports_images: true,
        reviewer_system_prompt: "review",
        timestamp: Some(1.0),
    });
    let wire = serde_json::to_string(&projection.messages).unwrap();
    assert!(wire.contains("Attached PDF (extracted text)") && wire.contains("Pay 24 euros."), "{wire}");
    assert!(!wire.contains("ordinary-secret-value") && !wire.contains("application/pdf"), "{wire}");
}

/// ts: advisor projection redacts registered runtime secrets
#[test]
fn advisor_projection_redacts_registered_runtime_secrets() {
    let opaque = "advisor-opaque-runtime-secret-6127";
    replace_secret_group("test:advisor-registry-secret", [opaque]);
    let projection = project_advisor_context(ProjectAdvisorContextInput {
        live_messages: &[AgentMessage::User(UserMessage {
            content: MessageContent::Text(format!("echo {opaque}")),
            timestamp: 1.0,
        })],
        inflight_tool_call_id: "advisor-call",
        executor_tools: &[],
        reviewer_context_window: 128_000.0,
        reviewer_supports_images: false,
        reviewer_system_prompt: "review",
        timestamp: Some(10.0),
    });
    let wire = serde_json::to_string(&projection.messages).unwrap();
    assert!(!wire.contains(opaque));
    assert!(wire.contains("credential redacted"));
    clear_secret_group("test:advisor-registry-secret");
}

/// rust-only: a secret that spans the length cut is removed before the text is cut
#[test]
fn a_secret_across_the_advisor_length_cut_leaves_nothing_behind() {
    let opaque = "advisor-cut-secret-7038-abcdefgh";
    replace_secret_group("test:advisor-cut-secret", [opaque]);
    let padding = "x ".repeat((ADVISOR_TEXT_MAX_CHARS - 16) / 2);
    let shown = redact_advisor_text(&format!("{padding}{opaque} tail"));
    assert!(!shown.contains("advisor-cut"), "{}", &shown[shown.len() - 120..]);
    clear_secret_group("test:advisor-cut-secret");
}

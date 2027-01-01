//! port-of: main/services/rpiv-btw/context.test.ts

use aiden_extensions::btw_shared::{BTW_CONTEXT_MESSAGES, BTW_HISTORY_TURNS};
use aiden_extensions::rpiv_btw::{
    BtwHistoryTurn, BuildBtwContextInput, bounded_context_messages, bounded_history, build_btw_context,
};
use aiden_json::json;
use aiden_pi_ai::{
    AssistantMessage, Content, Message, MessageContent, Model, ModelCost, StopReason, TextContent, ThinkingContent,
    ToolCall, ToolResultMessage, UserMessage,
};

fn test_model() -> Model {
    Model {
        id: "model-a".into(),
        name: "Model A".into(),
        provider: "provider-a".into(),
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

fn assistant_msg(model: &Model, content: Vec<Content>, stop_reason: StopReason, timestamp: f64) -> AssistantMessage {
    let mut m = AssistantMessage::pending(model, timestamp);
    m.content = content;
    m.stop_reason = stop_reason;
    m
}

/// ts: BTW context strips thinking/tool calls and bounds old messages
#[test]
fn btw_context_strips_thinking_tool_calls_and_bounds_old_messages() {
    let model = test_model();
    let messages: Vec<Message> = (0..(BTW_CONTEXT_MESSAGES + 20))
        .map(|index| {
            if index % 2 == 0 {
                Message::User(UserMessage {
                    content: MessageContent::Text(format!("question-{index}")),
                    timestamp: index as f64,
                })
            } else {
                Message::Assistant(assistant_msg(
                    &model,
                    vec![
                        Content::Thinking(ThinkingContent {
                            thinking: "private reasoning".into(),
                            thinking_signature: None,
                            redacted: None,
                        }),
                        Content::Text(TextContent { text: format!("answer-{index}"), text_signature: None }),
                        Content::ToolCall(ToolCall {
                            id: format!("tool-{index}"),
                            name: "write".into(),
                            arguments: aiden_json::Object::new(),
                            thought_signature: None,
                            namespace: None,
                            arguments_error: None,
                        }),
                    ],
                    StopReason::Stop,
                    index as f64,
                ))
            }
        })
        .collect();
    let bounded = bounded_context_messages(&messages);
    assert!(bounded.len() <= BTW_CONTEXT_MESSAGES);
    assert!(matches!(bounded.first(), Some(Message::User(_))));
    let serialized = serde_json::to_string(&bounded).unwrap();
    assert!(!serialized.contains("private reasoning"));
    assert!(!serialized.contains("toolCall"));
}

/// ts: BTW context drops tool calls and tool results with their content
#[test]
fn btw_context_drops_tool_calls_and_tool_results_with_their_content() {
    let model = test_model();
    let mut args = aiden_json::Object::new();
    args.insert("path", json!("/private"));
    let messages = vec![
        Message::User(UserMessage { content: MessageContent::Text("visible question".into()), timestamp: 1.0 }),
        Message::Assistant(assistant_msg(
            &model,
            vec![
                Content::text("visible answer"),
                Content::ToolCall(ToolCall {
                    id: "secret-read".into(),
                    name: "read".into(),
                    arguments: args,
                    thought_signature: None,
                    namespace: None,
                    arguments_error: None,
                }),
            ],
            StopReason::ToolUse,
            2.0,
        )),
        Message::ToolResult(ToolResultMessage {
            tool_call_id: "secret-read".into(),
            tool_name: "read".into(),
            content: vec![Content::text("TOP SECRET TOOL OUTPUT")],
            details: None,
            is_error: false,
            timestamp: 3.0,
        }),
        Message::User(UserMessage { content: MessageContent::Text("next visible question".into()), timestamp: 4.0 }),
    ];

    let serialized = serde_json::to_string(&bounded_context_messages(&messages)).unwrap();
    assert!(!serialized.contains("toolCall"));
    assert!(!serialized.contains("toolResult"));
    assert!(!serialized.contains("secret-read"));
    assert!(!serialized.contains("TOP SECRET"));
    assert!(!serialized.contains("/private"));
    assert!(serialized.contains("visible answer"));
    assert!(serialized.contains("next visible question"));
}

/// ts: BTW history keeps only a bounded newest suffix
#[test]
fn btw_history_keeps_only_a_bounded_newest_suffix() {
    let history: Vec<BtwHistoryTurn> = (0..20)
        .map(|i| BtwHistoryTurn { question: format!("q-{i}"), answer: format!("a-{i}"), timestamp: i as f64 })
        .collect();
    let bounded = bounded_history(&history);
    assert_eq!(bounded.len(), BTW_HISTORY_TURNS);
    assert_eq!(bounded[0].question, "q-12");
    assert_eq!(bounded.last().unwrap().question, "q-19");
}

/// ts: BTW build appends side history and question with no tools
#[test]
fn btw_build_appends_side_history_and_question_with_no_tools() {
    let model = test_model();
    let built = build_btw_context(BuildBtwContextInput {
        branch: &[
            Message::User(UserMessage { content: MessageContent::Text("main question".into()), timestamp: 1.0 }),
            Message::Assistant(assistant_msg(&model, vec![Content::text("main answer")], StopReason::Stop, 2.0)),
        ],
        history: &[BtwHistoryTurn { question: "prior side".into(), answer: "prior answer".into(), timestamp: 3.0 }],
        question: "current side",
        model: &model,
        retry: false,
    });
    assert!(matches!(built.messages.last(), Some(Message::User(_))));
    let serialized = serde_json::to_string(&built.messages).unwrap();
    let p1 = serialized.find("prior side").unwrap();
    let p2 = serialized.find("prior answer").unwrap();
    let p3 = serialized.find("current side").unwrap();
    assert!(p1 < p2 && p2 < p3);
}

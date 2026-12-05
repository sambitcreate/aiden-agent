//! port-of: main/services/generation-messages.test.ts
//!
//! Excluded here (see the ledger): the stored-provenance parser (`pi-message-storage.ts`) belongs
//! to the agent runtime, and grabbed browser elements arrive with computer use.

use aiden_generation_core::messages::{
    NoGrabbedElements, PiModelRef, StartMessage, chat_message_to_pi_message, chat_user_text_with_attachments,
    to_pi_messages,
};
use aiden_json::{JsString, Value, json};
use aiden_protocol::{Attachment, ChatMessage, ChatRole};
use aiden_shared::skill_provenance::SkillInvocationErrorCode;

fn model() -> PiModelRef {
    PiModelRef { id: "test".into(), api: "openai-completions".into(), provider: "test".into() }
}

fn attachments() -> Vec<Attachment> {
    aiden_json::from_value(json!([
        { "id": "text", "name": "note.txt", "mimeType": "text/plain", "kind": "text", "size": 4, "text": "note" },
        { "id": "image", "name": "capture.png", "mimeType": "image/png", "kind": "image", "size": 4, "data": "IMAGE_SENTINEL" }
    ]))
    .unwrap()
}

fn chat_message(value: Value) -> ChatMessage {
    aiden_json::from_value(value).unwrap()
}

fn rehydrate(message: Value, supports_images: bool, current: Option<&str>) -> Value {
    let current = current.map(JsString::from);
    chat_message_to_pi_message(&chat_message(message), &model(), supports_images, current.as_ref(), &NoGrabbedElements)
}

fn content(message: &Value) -> &Vec<Value> {
    message.get("content").and_then(Value::as_array).unwrap()
}

fn has_image(message: &Value) -> bool {
    content(message).iter().any(|part| part.get("type").and_then(Value::as_str) == Some("image"))
}

/// ts: keeps images only when the generation's effective model accepts them
#[test]
fn keeps_images_only_when_the_generation_s_effective_model_accepts_them() {
    let messages = [StartMessage {
        role: ChatRole::User,
        content: JsString::from("Inspect this."),
        attachments: Some(attachments()),
        grabbed_elements: None,
    }];
    let vision = to_pi_messages(&messages, &model(), true, 1.0, &NoGrabbedElements).remove(0);
    assert_eq!(vision.get("role").and_then(Value::as_str), Some("user"));
    assert!(has_image(&vision));
    assert!(aiden_json::to_string(vision.get("content").unwrap()).contains("note.txt"));

    let text = to_pi_messages(&messages, &model(), false, 1.0, &NoGrabbedElements).remove(0);
    assert_eq!(text.get("role").and_then(Value::as_str), Some("user"));
    assert!(!has_image(&text));
    let serialized = aiden_json::to_string(text.get("content").unwrap());
    assert!(serialized.contains("note.txt"));
    assert!(!serialized.contains("IMAGE_SENTINEL"));
    assert!(serialized.contains("Attached image reference: image_image (capture.png)"));
}

/// ts: matches Pi's installed tool-result image serialization gate
#[test]
fn matches_pi_s_installed_tool_result_image_serialization_gate() {
    let messages: Vec<aiden_pi_ai::types::Message> = aiden_json::from_value(json!([{
        "role": "toolResult",
        "toolCallId": "call",
        "toolName": "computer_use",
        "content": [
            { "type": "text", "text": "capture" },
            { "type": "image", "data": "TOOL_IMAGE_SENTINEL", "mimeType": "image/png" }
        ],
        "details": null,
        "isError": false,
        "timestamp": 1
    }]))
    .unwrap();
    let pi_model = |input: Value| -> aiden_pi_ai::types::Model {
        aiden_json::from_value(json!({
            "id": "test", "name": "Test", "api": "openai-completions", "provider": "test",
            "baseUrl": "https://example.test/v1", "reasoning": false, "input": input,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
            "contextWindow": 128_000, "maxTokens": 8_192
        }))
        .unwrap()
    };
    let serialize = |model: &aiden_pi_ai::types::Model| {
        aiden_json::to_string(
            &aiden_json::to_value(&aiden_pi_ai::transform::transform_messages(&messages, model, None, 1.0)).unwrap(),
        )
    };
    assert!(serialize(&pi_model(json!(["text", "image"]))).contains("TOOL_IMAGE_SENTINEL"));
    assert!(!serialize(&pi_model(json!(["text"]))).contains("TOOL_IMAGE_SENTINEL"));
}

/// ts: a shared image whose file is gone is named for the model instead of vanishing
#[test]
fn a_shared_image_whose_file_is_gone_is_named_for_the_model_instead_of_vanishing() {
    let message = rehydrate(
        json!({
            "id": "message-lost-image", "role": "user", "content": "What is in this?", "createdAt": 1,
            "attachments": [{ "id": "lost", "name": "receipt.png", "mimeType": "image/png", "kind": "image", "size": 70, "sha256": "e".repeat(64) }]
        }),
        true,
        None,
    );
    assert_eq!(message.get("role").and_then(Value::as_str), Some("user"));
    assert_eq!(
        message.get("content"),
        Some(&json!([{ "type": "text", "text": "What is in this?\n\n[Image unavailable: receipt.png]" }]))
    );
}

/// ts: journal rehydration preserves the authoritative chat timestamp
#[test]
fn journal_rehydration_preserves_the_authoritative_chat_timestamp() {
    let message = rehydrate(
        json!({ "id": "message-1", "role": "assistant", "content": "Persisted response", "createdAt": 123_456 }),
        false,
        None,
    );
    assert_eq!(message.get("role").and_then(Value::as_str), Some("assistant"));
    assert_eq!(message.get("timestamp").and_then(Value::as_f64), Some(123_456.0));
}

/// ts: journal rehydration preserves bounded continuity for an image-only assistant reply
#[test]
fn journal_rehydration_preserves_bounded_continuity_for_an_image_only_assistant_reply() {
    let message = rehydrate(
        json!({
            "id": "message-image-only", "role": "assistant", "content": "", "createdAt": 123_457,
            "attachments": [{ "id": "displayed-image", "name": "private-name.png", "mimeType": "image/png", "kind": "image", "size": 4, "data": "PRIVATE_IMAGE_BYTES" }]
        }),
        false,
        None,
    );
    assert_eq!(message.get("role").and_then(Value::as_str), Some("assistant"));
    assert_eq!(
        message.get("content"),
        Some(&json!([{ "type": "text", "text": "[Assistant displayed 1 inline image.]" }]))
    );
    let serialized = aiden_json::to_string(&message).to_lowercase();
    assert!(!serialized.contains("private-name") && !serialized.contains("private_image_bytes"));
}

/// ts: journal rehydration never counts a visual's snapshot as an image the assistant displayed
#[test]
fn journal_rehydration_never_counts_a_visual_s_snapshot_as_an_image_the_assistant_displayed() {
    let image = |id: String| json!({ "id": id, "name": "visual.png", "mimeType": "image/png", "kind": "image", "size": 4, "data": "PRIVATE_IMAGE_BYTES" });
    let message = rehydrate(
        json!({
            "id": "message-visual-only", "role": "assistant", "content": "", "createdAt": 123_458,
            "attachments": [image(format!("visual-snapshot_{}", "a".repeat(64))), image("displayed-image".into())]
        }),
        false,
        None,
    );
    assert_eq!(
        message.get("content"),
        Some(&json!([{ "type": "text", "text": "[Assistant displayed 1 inline image.]" }]))
    );
}

/// ts: journal rehydration preserves canonical mixed-provider Pi provenance
#[test]
fn journal_rehydration_preserves_canonical_mixed_provider_pi_provenance() {
    let canonical = json!({
        "role": "assistant",
        "content": [
            { "type": "thinking", "thinking": "Provider-authored thought" },
            { "type": "text", "text": "Historical answer" }
        ],
        "api": "anthropic-messages",
        "provider": "anthropic",
        "model": "claude-historical",
        "responseModel": "claude-historical-2026",
        "responseId": "response-historical",
        "usage": {
            "input": 10, "output": 4, "cacheRead": 2, "cacheWrite": 3, "cacheWrite1h": 1, "totalTokens": 19,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
        },
        "stopReason": "stop",
        "timestamp": 456
    });
    let message = rehydrate(
        json!({ "id": "message-provenance", "role": "assistant", "content": "Historical answer", "createdAt": 456, "pi": canonical.clone() }),
        false,
        None,
    );
    assert_eq!(message, canonical);
    assert_eq!(message.get("provider").and_then(Value::as_str), Some("anthropic"));
    assert_eq!(message.get("model").and_then(Value::as_str), Some("claude-historical"));
}

/// ts: an explicit invocation overrides only the exact in-memory current turn
#[test]
fn an_explicit_invocation_overrides_only_the_exact_in_memory_current_turn() {
    let persisted = json!({
        "id": "message-2", "role": "user", "content": "Inspect this.", "createdAt": 234_567,
        "attachments": aiden_json::to_value(&attachments()).unwrap()
    });
    let journal = rehydrate(persisted.clone(), true, None);
    assert!(!aiden_json::to_string(&journal).contains("PRIVATE_SKILL_INSTRUCTIONS"));

    let current = rehydrate(
        persisted,
        true,
        Some(
            "<skill name=\"Review\">PRIVATE_SKILL_INSTRUCTIONS</skill>\n\nAttached file: note.txt\n```\nnote\n```\n\nInspect this.",
        ),
    );
    let serialized = aiden_json::to_string(&current);
    assert!(serialized.contains("PRIVATE_SKILL_INSTRUCTIONS"));
    assert_eq!(serialized.matches("Attached file: note.txt").count(), 1);
    assert!(serialized.contains("IMAGE_SENTINEL"));
    assert!(serialized.find("PRIVATE_SKILL_INSTRUCTIONS").unwrap() < serialized.find("note.txt").unwrap());
}

/// ts: skill message text is rejected before aggregate attachment concatenation exceeds its budget
#[test]
fn skill_message_text_is_rejected_before_aggregate_attachment_concatenation_exceeds_its_budget() {
    let error = chat_user_text_with_attachments("12345", None, 4.0, None, &NoGrabbedElements).unwrap_err();
    assert_eq!(error.code, SkillInvocationErrorCode::InstructionsTooLarge);
    let error =
        chat_user_text_with_attachments("tail", Some(&attachments()), 30.0, None, &NoGrabbedElements).unwrap_err();
    assert_eq!(error.code, SkillInvocationErrorCode::InstructionsTooLarge);
}

//! port-of: main/services/generation-messages.test.ts
//!
//! Excluded here (see the ledger): the stored-provenance parser (`pi-message-storage.ts`) belongs
//! to the agent runtime.

use aiden_generation_core::image_references::ImageReferences;
use aiden_generation_core::messages::{
    NoGrabbedElements, PiModelRef, StandardGrabbedElements, StartMessage, chat_message_to_pi_message,
    chat_user_text_with_attachments, to_pi_messages,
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
    chat_message_to_pi_message(
        &chat_message(message),
        &model(),
        supports_images,
        false,
        current.as_ref(),
        &NoGrabbedElements,
    )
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
    let vision = to_pi_messages(&messages, &model(), true, false, 1.0, &NoGrabbedElements).remove(0);
    assert_eq!(vision.get("role").and_then(Value::as_str), Some("user"));
    assert!(has_image(&vision));
    assert!(aiden_json::to_string(vision.get("content").unwrap()).contains("note.txt"));

    let text = to_pi_messages(&messages, &model(), false, false, 1.0, &NoGrabbedElements).remove(0);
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

fn grabbed(id: &str) -> Value {
    let source = json!({
        "filePath": "src/components/LandingHeroClient.tsx", "line": 42, "column": 7, "symbolicated": true
    });
    json!({
        "version": 1,
        "id": id,
        "label": "<LandingHeroClient />",
        "framework": "react",
        "componentName": "LandingHeroClient",
        "componentStack": [
            { "name": "LandingHeroClient", "environment": "client", "source": source },
            { "name": "HomePage", "environment": "server" }
        ],
        "source": source,
        "props": { "variant": "primary", "disabled": false },
        "tagName": "section",
        "selector": "main > section.hero",
        "htmlSnippet": "<section class=\"hero\"><h1>Hello</h1></section>",
        "boundingBox": { "x": 12, "y": 80, "width": 960, "height": 420 },
        "pageUrl": "http://localhost:3000/",
        "pageTitle": "Landing",
        "thumbnailAttachmentId": thumb_id(id),
        "capturedAt": 1_700_000_000_000_i64
    })
}

fn thumb_id(id: &str) -> String {
    aiden_shared::browser_element_grab::grabbed_element_thumbnail_id(id).unwrap()
}

fn with(mut element: Value, changes: &[(&str, Option<Value>)]) -> Value {
    let object = element.as_object_mut().unwrap();
    for (key, value) in changes {
        match value {
            Some(value) => {
                object.insert(*key, value.clone());
            }
            None => {
                object.remove(key);
            }
        }
    }
    element
}

fn image(id: &str, name: &str, data: &str) -> Value {
    json!({ "id": id, "name": name, "mimeType": "image/png", "kind": "image", "size": 4, "data": data })
}

fn rehydrate_grab(message: Value, supports_images: bool, current: Option<&str>) -> Value {
    let current = current.map(JsString::from);
    let message = chat_message(message);
    chat_message_to_pi_message(&message, &model(), supports_images, false, current.as_ref(), &StandardGrabbedElements)
}

fn parts(message: &Value, kind: &str, field: &str) -> Vec<String> {
    content(message)
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some(kind))
        .filter_map(|part| part.get(field).and_then(Value::as_str).map(str::to_owned))
        .collect()
}

/// ts: grabbed elements serialize deterministically for vision and text-only models without noisy fallbacks
#[test]
fn grabbed_elements_serialize_deterministically_without_noisy_fallbacks() {
    let message = |one: &str, two: &str, captured: i64| {
        let first = with(
            grabbed(one),
            &[("label", Some(Value::from("<Hero />"))), ("capturedAt", Some(Value::from(captured)))],
        );
        let second = with(
            grabbed(two),
            &[
                ("label", Some(Value::from("button.cta"))),
                ("framework", Some(Value::from("dom"))),
                ("componentName", None),
                ("componentStack", None),
                ("source", None),
                ("props", None),
                ("tagName", Some(Value::from("button"))),
                ("selector", Some(Value::from("button.cta"))),
                ("capturedAt", Some(Value::from(captured))),
            ],
        );
        json!({
            "id": "msg-grab",
            "role": "user",
            "content": "Tighten spacing",
            "createdAt": 500,
            "attachments": [
                image(&thumb_id(two), "button.png", "THUMB_TWO"),
                image("user-photo", "photo.png", "USER_PHOTO"),
                image(&thumb_id(one), "hero.png", "THUMB_ONE")
            ],
            "grabbedElements": [first, second]
        })
    };
    let first = message("el_one", "el_two", 1_700_000_000_000);

    // Vision model: thumbnail notes, the regular image, then the #1..#N thumbnails.
    let vision = rehydrate_grab(first.clone(), true, None);
    assert_eq!(vision.get("role").and_then(Value::as_str), Some("user"));
    let text = parts(&vision, "text", "text").join("\n");
    assert!(text.contains("<attached-browser-elements>"));
    assert!(text.contains("## Element 1: <Hero />"));
    assert!(text.contains("## Element 2: button.cta"));
    assert_eq!(text.matches("- Thumbnail: attached cropped screenshot").count(), 2);
    assert!(!text.contains("1700000000000"), "capturedAt must never enter prompt");
    assert!(!text.contains("el_one"), "random element id must never enter prompt");
    assert_eq!(parts(&vision, "image", "data"), ["USER_PHOTO", "THUMB_ONE", "THUMB_TWO"]);

    // Cache stability: new ids and capture times yield identical prompt text.
    let reran = rehydrate_grab(message("el_one_v2", "el_two_v2", 9_999_999), true, None);
    assert_eq!(parts(&reran, "text", "text").join("\n"), text);

    // Text-only model: full metadata, no thumbnail notes, images or thumbnail fallback lines.
    let text_only = rehydrate_grab(first, false, None);
    assert!(!has_image(&text_only));
    let body = parts(&text_only, "text", "text").join("\n");
    assert!(body.contains("<attached-browser-elements>"));
    assert!(body.contains("LandingHeroClient.tsx:42:7"));
    assert!(body.contains("Attached image reference: image_user-photo (photo.png)"));
    for noise in ["- Thumbnail:", "grab-thumb_", "hero.png", "button.png"] {
        assert!(!body.contains(noise), "{noise}");
    }
}

/// ts: grabbed elements without thumbnails still serialize with empty user text and omit unavailable-image noise
#[test]
fn grabbed_elements_without_thumbnails_still_serialize() {
    let plain = with(grabbed("el_plain"), &[("thumbnailAttachmentId", None)]);
    let message = rehydrate_grab(
        json!({ "id": "msg-no-thumb", "role": "user", "content": "", "createdAt": 600, "grabbedElements": [plain] }),
        true,
        None,
    );
    let text = parts(&message, "text", "text").join("\n");
    assert!(text.contains("<attached-browser-elements>"));
    assert!(!text.contains("- Thumbnail:"));

    let missing = rehydrate_grab(
        json!({
            "id": "msg-missing-thumb",
            "role": "user",
            "content": "Check this",
            "createdAt": 601,
            "grabbedElements": [grabbed("el_missing_thumb")],
            "attachments": [{
                "id": thumb_id("el_missing_thumb"), "name": "hero.png", "mimeType": "image/png", "kind": "image",
                "size": 42, "sha256": "a".repeat(64)
            }]
        }),
        true,
        None,
    );
    let serialized = aiden_json::to_string(missing.get("content").unwrap());
    assert!(!serialized.contains("Image unavailable"));
    assert!(!serialized.contains("- Thumbnail:"));
}

/// ts: explicit skill invocation includes grabbed elements once and keeps thumbnails for vision models
#[test]
fn explicit_skill_invocation_includes_grabbed_elements_once() {
    let element = grabbed("el_skill");
    let thumb = image(&thumb_id("el_skill"), "hero.png", "SKILL_THUMB");
    let attachments: Vec<Attachment> = aiden_json::from_value(json!([thumb])).unwrap();
    let elements = [element.clone()];
    let body = |text: &str, max: f64| {
        chat_user_text_with_attachments(text, Some(&attachments), max, Some(&elements), &StandardGrabbedElements)
    };
    let text = body("Fix alignment", 100_000.0).unwrap();
    assert!(text.contains("<attached-browser-elements>"));
    assert!(!text.contains("- Thumbnail:"));
    assert!(text.contains("Fix alignment"));
    assert_eq!(body("Fix", 40.0).unwrap_err().code, SkillInvocationErrorCode::InstructionsTooLarge);

    let wrapped = format!("<skill name=\"Polish\">Polish UI.</skill>\n\n{text}");
    let persisted = json!({
        "id": "msg-skill-grab", "role": "user", "content": "Fix alignment", "createdAt": 700,
        "attachments": [thumb], "grabbedElements": [element]
    });
    let vision = rehydrate_grab(persisted.clone(), true, Some(&wrapped));
    assert_eq!(parts(&vision, "text", "text").join("\n").matches("<attached-browser-elements>").count(), 1);
    assert_eq!(parts(&vision, "image", "data"), ["SKILL_THUMB"]);

    let text_only = rehydrate_grab(persisted, false, Some(&wrapped));
    assert!(!has_image(&text_only));
    assert!(!aiden_json::to_string(text_only.get("content").unwrap()).contains("Attached image reference"));
}

/// ts: model image references exclude grabbed-element thumbnails from list_image_references and resolve
#[test]
fn model_image_references_exclude_grabbed_element_thumbnails() {
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
    let picture = |id: &str, name: &str| json!({ "id": id, "name": name, "mimeType": "image/png", "kind": "image", "size": 70, "data": png });
    let thumbnail = thumb_id("el_1");
    let images: Vec<Attachment> = aiden_json::from_value(json!([
        picture("chat-photo", "photo.png"),
        picture(&thumbnail, "LandingHeroClient.png")
    ]))
    .unwrap();

    let references = ImageReferences::new(&images, &images, &[]);
    let listed = references.list();
    assert_eq!(listed.iter().map(|image| image.id.as_str()).collect::<Vec<_>>(), ["chat-photo"]);
    assert_eq!((listed[0].name.as_str(), listed[0].bytes), ("photo.png", 70.0));
    assert_eq!(references.resolve("chat-photo").unwrap().data, png);
    assert!(references.resolve(&thumbnail).unwrap_err().contains("missing, changed, or does not belong"));

    // An image edited or removed since the generation started is no longer its reference.
    let mut edited = images.clone();
    edited[0].data = Some("AAAA".to_owned());
    assert!(ImageReferences::new(&images, &edited, &[]).list().is_empty());
    assert!(ImageReferences::new(&images, &[], &[]).list().is_empty());
}

/// rust-only: `userMessage` of `generation-messages.ts:92-170` at 949c8031c2, whose own tests are in
/// `pdf-extract.test.ts` (ported in aiden-chat-orchestration, `attachments/pdf_models.rs`).
#[test]
fn a_pdf_is_a_part_of_its_own_or_text_and_one_without_its_file_is_named() {
    let data = "JVBERi0xLjQK";
    let message = json!({
        "id": "message-pdf", "role": "user", "content": "Read this", "createdAt": 1,
        "attachments": [
            { "id": "pdf", "name": "report.pdf", "mimeType": "application/pdf", "kind": "document", "size": 9, "data": data },
            { "id": "gone", "name": "gone.pdf", "mimeType": "application/pdf", "kind": "document", "size": 9 }
        ]
    });
    let message = |pdfs| {
        let message = chat_message(message.clone());
        chat_message_to_pi_message(&message, &model(), true, pdfs, None, &NoGrabbedElements).get("content").cloned()
    };
    assert_eq!(
        message(true),
        Some(json!([
            { "type": "text", "text": "Read this\n\n[Document unavailable: gone.pdf]" },
            { "type": "image", "mimeType": "application/pdf", "data": data }
        ]))
    );
    let text = aiden_pdf::attached_pdf_text(data, "report.pdf");
    assert!(text.contains("report.pdf"));
    assert_eq!(
        message(false),
        Some(json!([{ "type": "text", "text": format!("{text}\n\nRead this\n\n[Document unavailable: gone.pdf]") }]))
    );
}

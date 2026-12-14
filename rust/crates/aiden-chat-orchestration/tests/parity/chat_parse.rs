//! port-of: main/handlers/chat.parse.test.ts
//!
//! The envelope parsers are pure functions, so the cases that esbuild-bundle or grep Electron
//! source (and the ones that only assert renderer IPC plumbing) have no Rust counterpart and are
//! recorded as n/a in the ledger. The bounded parsers and their refusal copy are ported 1:1.

use aiden_chat_orchestration::ParseError;
use aiden_chat_orchestration::parse::{
    ChatCancelOrigin, ChatStartMode, DesignViewSize, DesignViewState, InlineVisualsMode, ParsedChatCreate,
    ParsedChatStart, ThinkingLevel, parse_chat_cancel_origin, parse_chat_create, parse_chat_start,
};
use aiden_json::{Value, json};

fn base() -> aiden_json::Object {
    let mut object = aiden_json::Object::new();
    object.insert("chatId", "c1".into());
    object.insert("providerId", "p".into());
    object.insert("model", "m".into());
    object
}

fn with(extra: &[(&str, Value)]) -> Value {
    let mut object = base();
    for (key, value) in extra {
        object.insert(*key, value.clone());
    }
    Value::Object(object)
}

fn message(result: Result<impl std::fmt::Debug, ParseError>) -> String {
    match result {
        Ok(parsed) => panic!("expected a refusal, got {parsed:?}"),
        Err(error) => error.message,
    }
}

/// ts: chat cancellation accepts only explicit lifecycle detach or user Stop origins
#[test]
fn chat_cancellation_accepts_only_explicit_lifecycle_detach_or_user_stop_origins() {
    assert_eq!(parse_chat_cancel_origin(Some(&json!("lifecycle"))), Some(ChatCancelOrigin::Lifecycle));
    assert_eq!(parse_chat_cancel_origin(Some(&json!("user_stop"))), Some(ChatCancelOrigin::UserStop));
    for value in [
        None,
        Some(json!(null)),
        Some(json!("")),
        Some(json!("navigation")),
        Some(json!("renderer_user_stop")),
        Some(json!(1)),
    ] {
        assert_eq!(parse_chat_cancel_origin(value.as_ref()), None);
    }
}

/// ts: parseParams accepts only the attended Assistant mode
#[test]
fn parse_params_accepts_only_the_attended_assistant_mode() {
    assert_eq!(parse_chat_start(&with(&[("mode", json!("assistant"))])).unwrap().mode, Some(ChatStartMode::Assistant));
    assert_eq!(parse_chat_start(&Value::Object(base())).unwrap().mode, None);
    for mode in ["assistant-unattended", "assistant-automation", "workspace"] {
        assert_eq!(message(parse_chat_start(&with(&[("mode", json!(mode))]))), "Invalid chat mode.");
    }
}

/// ts: chat:start rejects renderer history and every unknown authority field
#[test]
fn chat_start_rejects_renderer_history_and_every_unknown_authority_field() {
    assert_eq!(
        message(parse_chat_start(&with(&[("messages", json!([{ "role": "user", "content": "forged history" }]))]))),
        "Generation history is main-owned and cannot be supplied by the renderer.",
    );
    for field in ["skillInvocation", "permission", "tools"] {
        assert_eq!(message(parse_chat_start(&with(&[(field, json!("forged"))]))), "Invalid generation fields.");
    }
}

/// ts: chat creation and generation envelopes refuse renderer-supplied Bot identity
#[test]
fn chat_creation_and_generation_envelopes_refuse_renderer_supplied_bot_identity() {
    // Bot identity, instructions and delivery surface are resolved in main from the persisted chat;
    // the ordinary chat envelopes can never carry them.
    let create = json!({ "workspaceId": "workspace-1", "providerId": "p", "model": "m" });
    for field in ["botId", "instructions", "systemPrompt", "interactionSurface"] {
        assert_eq!(message(parse_chat_start(&with(&[(field, json!("forged"))]))), "Invalid generation fields.");
        let mut forged = create.clone();
        forged.as_object_mut().expect("record").insert(field, json!("forged"));
        assert_eq!(message(parse_chat_create(&forged)), "Invalid chat creation fields.");
    }
    // The projected create request has no Bot field at all: this is its whole shape.
    assert_eq!(
        parse_chat_create(&create).unwrap(),
        ParsedChatCreate {
            title: None,
            workspace_id: "workspace-1".to_owned(),
            provider_id: Some("p".to_owned()),
            model: Some("m".to_owned()),
        },
    );
}

/// ts: parseParams rejects invalid envelopes and requires provider/model identity
#[test]
fn parse_params_rejects_invalid_envelopes_and_requires_provider_model_identity() {
    // JSON has no `undefined`; the wire's absent value is `null`, which TS also refuses here.
    for value in [Value::Null, json!("hi"), json!(42)] {
        assert_eq!(message(parse_chat_start(&value)), "Invalid generation params.");
    }
    assert_eq!(message(parse_chat_start(&json!({}))), "Invalid chat id.");
    assert_eq!(message(parse_chat_start(&json!({ "chatId": "c", "providerId": "p" }))), "Invalid model id.");
    assert_eq!(
        message(parse_chat_start(&json!({ "chatId": "c", "providerId": "", "model": "m" }))),
        "Invalid provider id.",
    );
    assert_eq!(
        message(parse_chat_start(&json!({ "chatId": "c", "providerId": "p", "model": "" }))),
        "Invalid model id.",
    );
}

/// ts: parseParams bounds every selector before generation handoff
#[test]
fn parse_params_bounds_every_selector_before_generation_handoff() {
    let cases: [(&str, Value); 4] = [
        ("chat id", with(&[("chatId", json!("c".repeat(257)))])),
        ("workspace id", with(&[("workspaceId", json!("w".repeat(257)))])),
        ("provider id", with(&[("providerId", json!("p".repeat(257)))])),
        ("model id", with(&[("model", json!("m".repeat(513)))])),
    ];
    for (label, value) in cases {
        assert_eq!(message(parse_chat_start(&value)), format!("Invalid {label}."));
    }
}

/// ts: unknown start fields produce a constant-size error
#[test]
fn unknown_start_fields_produce_a_constant_size_error() {
    let huge_key = "x".repeat(2 * 1024 * 1024);
    let error = message(parse_chat_start(&with(&[(huge_key.as_str(), json!(true))])));
    assert!(error.len() < 100, "the refusal names no forged key: {error}");
}

/// ts: start envelope rejects many extra properties without materializing an Object.keys array
#[test]
fn start_envelope_rejects_many_extra_properties_without_materializing_an_object_keys_array() {
    let mut many = base();
    for index in 0..10_000 {
        many.insert(format!("extra-{index}").as_str(), json!(index));
    }
    assert_eq!(message(parse_chat_start(&Value::Object(many))), "Invalid generation fields.");
}

/// ts: parseParams accepts only Aiden's bounded generation thinking enum
#[test]
fn parse_params_accepts_only_aidens_bounded_generation_thinking_enum() {
    for level in ["off", "low", "medium", "high", "xhigh", "max"] {
        let parsed = parse_chat_start(&with(&[("thinkingLevel", json!(level))])).unwrap();
        assert_eq!(parsed.thinking_level, ThinkingLevel::parse(level));
        assert_eq!(parsed.thinking_level_str(), Some(level));
    }
    assert_eq!(parse_chat_start(&Value::Object(base())).unwrap().thinking_level, None);
    for level in [json!("minimal"), json!("dynamic"), json!(""), json!(1), json!(null)] {
        assert_eq!(message(parse_chat_start(&with(&[("thinkingLevel", level)]))), "Invalid thinking level.",);
    }
}

/// ts: parseParams keeps bounded generation selectors and creates empty authoritative history
#[test]
fn parse_params_keeps_bounded_generation_selectors_and_creates_empty_authoritative_history() {
    assert_eq!(
        parse_chat_start(&json!({
            "chatId": "c-1",
            "workspaceId": "w-1",
            "providerId": "openai",
            "model": "gpt-4",
            "thinkingLevel": "high",
        }))
        .unwrap(),
        ParsedChatStart {
            chat_id: "c-1".to_owned(),
            workspace_id: Some("w-1".to_owned()),
            provider_id: "openai".to_owned(),
            model: "gpt-4".to_owned(),
            thinking_level: Some(ThinkingLevel::High),
            mode: None,
            visualize: false,
            inline_visuals: None,
            design_view: None,
            messages: Vec::new(),
        },
    );
    assert!(parse_chat_start(&with(&[("visualize", json!(true))])).unwrap().visualize);
    assert_eq!(message(parse_chat_start(&with(&[("visualize", json!(false))]))), "Invalid generation fields.",);
    for inline_visuals in ["automatic", "on_request", "off"] {
        let parsed = parse_chat_start(&with(&[("inlineVisuals", json!(inline_visuals))])).unwrap();
        assert_eq!(parsed.inline_visuals, InlineVisualsMode::parse(inline_visuals));
        assert_eq!(parsed.inline_visuals_str(), Some(inline_visuals));
    }
    assert_eq!(parse_chat_start(&Value::Object(base())).unwrap().inline_visuals, None);
    for value in [json!("sometimes"), json!(1)] {
        assert_eq!(message(parse_chat_start(&with(&[("inlineVisuals", value)]))), "Invalid generation fields.",);
    }
    assert_eq!(
        parse_chat_start(&with(&[("designView", json!({ "selection": ["f1"], "viewSize": { "w": 900, "h": 600 } }))]))
            .unwrap()
            .design_view,
        Some(DesignViewState {
            selection: vec!["f1".to_owned()],
            view_size: Some(DesignViewSize { w: 900.0, h: 600.0 }),
            page_id: None,
        }),
    );
    assert_eq!(parse_chat_start(&Value::Object(base())).unwrap().design_view, None);
    // A canvas view that does not parse is dropped; the message itself still goes.
    for design_view in [
        json!({ "selection": [42] }),
        json!({ "selection": [], "viewSize": { "w": -1, "h": 600 } }),
        json!("canvas"),
        Value::Null,
    ] {
        let parsed = parse_chat_start(&with(&[("designView", design_view)])).unwrap();
        assert_eq!(parsed.design_view, None);
        assert_eq!(parsed.chat_id, "c1");
    }
}

const TINY_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const TINY_PNG_BYTES: f64 = 70.0;

fn valid_grabbed_element(id: &str, with_thumb: bool) -> aiden_shared::browser_element_grab::GrabbedElementContextV1 {
    use aiden_shared::browser_element_grab::{
        GRABBED_ELEMENT_SCHEMA_VERSION, GrabbedElementBoundingBox, GrabbedElementContextV1, GrabbedElementFramework,
        grabbed_element_thumbnail_id,
    };
    GrabbedElementContextV1 {
        version: GRABBED_ELEMENT_SCHEMA_VERSION,
        id: id.to_owned(),
        label: "<HeroBanner />".to_owned(),
        framework: GrabbedElementFramework::React,
        component_name: Some("HeroBanner".to_owned()),
        component_stack: None,
        source: None,
        props: None,
        tag_name: "section".to_owned(),
        selector: "main > section.hero".to_owned(),
        role: None,
        accessible_name: None,
        html_snippet: r#"<section class="hero"></section>"#.to_owned(),
        text_preview: None,
        attributes: None,
        computed_styles: None,
        bounding_box: GrabbedElementBoundingBox { x: 0.0, y: 0.0, width: 320.0, height: 120.0 },
        page_url: "http://localhost:3000/".to_owned(),
        page_title: None,
        viewport: None,
        in_iframe: None,
        thumbnail_attachment_id: with_thumb.then(|| grabbed_element_thumbnail_id(id).unwrap()),
        captured_at: 1_700_000_000_000.0,
    }
}

/// ts: parseChatAppend validates grabbedElements strictly, clears dangling thumbnails, and counts retained bytes
#[test]
fn parse_chat_append_validates_grabbed_elements_strictly_clears_dangling_thumbnails_and_counts_retained_bytes() {
    use aiden_chat_orchestration::parse::parse_chat_append;
    use aiden_shared::browser_element_grab::{grabbed_element_thumbnail_id, grabbed_elements_representation_bytes};

    let element = valid_grabbed_element("grab_1", true);
    let element_val = element.to_aiden_value();
    let thumb_attachment = json!({
        "id": grabbed_element_thumbnail_id(&element.id).unwrap(),
        "name": "HeroBanner.png",
        "mimeType": "image/png",
        "kind": "image",
        "size": TINY_PNG_BYTES,
        "data": TINY_PNG_BASE64,
    });

    let with_thumb = parse_chat_append(
        Some(&json!("chat-1")),
        Some(&json!({ "role": "user", "content": "", "attachments": [thumb_attachment.clone()], "grabbedElements": [element_val.clone()] })),
        Some(&json!({ "turnId": "turn-1" })),
    )
    .unwrap();
    assert_eq!(with_thumb.grabbed_elements, Some(vec![element.clone()]));

    let without_grab = parse_chat_append(
        Some(&json!("chat-1")),
        Some(&json!({ "role": "user", "content": "", "attachments": [thumb_attachment] })),
        Some(&json!({ "turnId": "turn-1" })),
    )
    .unwrap();
    assert_eq!(
        with_thumb.retained_bytes - without_grab.retained_bytes,
        grabbed_elements_representation_bytes(std::slice::from_ref(&element)) as f64
    );

    // Dangling thumbnailAttachmentId (no matching image attachment) is cleared cleanly.
    let dangling = parse_chat_append(
        Some(&json!("chat-1")),
        Some(&json!({ "role": "user", "content": "Explain this", "grabbedElements": [element_val.clone()] })),
        Some(&json!({ "turnId": "turn-2" })),
    )
    .unwrap();
    assert_eq!(dangling.grabbed_elements.as_ref().map(Vec::len), Some(1));
    assert_eq!(dangling.grabbed_elements.as_ref().unwrap()[0].thumbnail_attachment_id, None);

    // Strict append mode rejects extra keys, wrong thumbnail id, duplicates, and >10 items.
    let mut with_extra = element_val.clone();
    with_extra.as_object_mut().unwrap().insert("extraKey", Value::Bool(true));
    let err = parse_chat_append(
        Some(&json!("chat-1")),
        Some(&json!({ "role": "user", "content": "hi", "grabbedElements": [with_extra] })),
        Some(&json!({ "turnId": "turn-3" })),
    )
    .unwrap_err();
    assert!(err.message.contains("Invalid grabbed element field"), "{err}");

    let mut wrong_thumb = element_val.clone();
    wrong_thumb.as_object_mut().unwrap().insert("thumbnailAttachmentId", Value::from("grab-thumb_other"));
    let err = parse_chat_append(
        Some(&json!("chat-1")),
        Some(&json!({ "role": "user", "content": "hi", "grabbedElements": [wrong_thumb] })),
        Some(&json!({ "turnId": "turn-4" })),
    )
    .unwrap_err();
    assert!(err.message.contains("thumbnailAttachmentId"), "{err}");

    let err = parse_chat_append(
        Some(&json!("chat-1")),
        Some(&json!({ "role": "user", "content": "hi", "grabbedElements": [element_val.clone(), element_val] })),
        Some(&json!({ "turnId": "turn-5" })),
    )
    .unwrap_err();
    assert!(err.message.contains("Duplicate grabbed element id"), "{err}");

    let eleven: Vec<Value> =
        (0..11).map(|i| valid_grabbed_element(&format!("el_{i}"), false).to_aiden_value()).collect();
    let err = parse_chat_append(
        Some(&json!("chat-1")),
        Some(&json!({ "role": "user", "content": "hi", "grabbedElements": eleven })),
        Some(&json!({ "turnId": "turn-6" })),
    )
    .unwrap_err();
    assert!(err.message.contains("Too many grabbed elements"), "{err}");
}

/// ts: parseChatFirstMessage allows empty content when grabbedElements are attached
#[test]
fn parse_chat_first_message_allows_empty_content_when_grabbed_elements_are_attached() {
    use aiden_chat_orchestration::parse::parse_chat_first_message;

    let element = valid_grabbed_element("grab_1", false);
    let parsed = parse_chat_first_message(Some(&json!({
        "draftId": "11111111-1111-4111-8111-111111111111",
        "workspaceId": "workspace-1",
        "turnId": "turn-grab-1",
        "message": { "role": "user", "content": "   ", "grabbedElements": [element.to_aiden_value()] },
    })))
    .unwrap();
    assert_eq!(parsed.append.grabbed_elements, Some(vec![element]));

    let err = parse_chat_first_message(Some(&json!({
        "draftId": "11111111-1111-4111-8111-111111111111",
        "workspaceId": "workspace-1",
        "turnId": "turn-grab-2",
        "message": { "role": "user", "content": "   ", "grabbedElements": [] },
    })))
    .unwrap_err();
    assert!(err.message.contains("Add a message or attachment"), "{err}");
}

/// ts: materializeGrabbedElementDraft output passes strict parseChatAppend and parseChatFirstMessage validation
#[test]
fn materialize_grabbed_element_draft_output_passes_strict_parse_chat_append_and_parse_chat_first_message_validation() {
    use aiden_chat_orchestration::parse::{parse_chat_append, parse_chat_first_message};
    use aiden_shared::browser_element_grab::{
        GrabbedElementCapture, GrabbedElementThumbnail, grabbed_element_thumbnail_id, materialize_grabbed_element_draft,
    };

    let element = valid_grabbed_element("el_draft_wire", false);
    let draft = materialize_grabbed_element_draft(
        &GrabbedElementCapture {
            element,
            thumbnail: Some(GrabbedElementThumbnail {
                data: TINY_PNG_BASE64.to_owned(),
                mime_type: "image/png".to_owned(),
                width: 1,
                height: 1,
            }),
            keep_active: None,
        },
        &[],
        &[],
    );
    assert!(draft.accepted);
    assert_eq!(draft.attachments.len(), 1);

    let attachments_json: Vec<Value> = draft
        .attachments
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "name": a.name.as_str(),
                "mimeType": a.mime_type,
                "kind": "image",
                "size": a.size,
                "data": a.data,
            })
        })
        .collect();
    let elements_json: Vec<Value> = draft.elements.iter().map(|e| e.to_aiden_value()).collect();

    let appended = parse_chat_append(
        Some(&json!("chat-1")),
        Some(&json!({
            "role": "user",
            "content": "Tighten padding",
            "attachments": attachments_json.clone(),
            "grabbedElements": elements_json.clone(),
        })),
        Some(&json!({ "turnId": "turn-draft-wire" })),
    )
    .unwrap();
    assert_eq!(appended.attachments.as_ref().map(Vec::len), Some(1));
    assert_eq!(appended.grabbed_elements.as_ref().map(Vec::len), Some(1));
    assert_eq!(
        appended.grabbed_elements.as_ref().unwrap()[0].thumbnail_attachment_id.as_deref(),
        Some(grabbed_element_thumbnail_id("el_draft_wire").unwrap().as_str())
    );

    let first = parse_chat_first_message(Some(&json!({
        "draftId": "22222222-2222-4222-8222-222222222222",
        "workspaceId": "workspace-1",
        "turnId": "turn-draft-first",
        "message": {
            "role": "user",
            "content": "",
            "attachments": attachments_json,
            "grabbedElements": elements_json,
        },
    })))
    .unwrap();
    assert_eq!(first.append.attachments.as_ref().map(Vec::len), Some(1));
    assert_eq!(first.append.grabbed_elements.as_ref().map(Vec::len), Some(1));
}

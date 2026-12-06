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

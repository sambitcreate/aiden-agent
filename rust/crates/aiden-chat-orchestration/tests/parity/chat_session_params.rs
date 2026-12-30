//! port-of: main/handlers/chat-session-params.test.ts

use aiden_chat_orchestration::parse::session::MAX_CHAT_ID_CHARS;
use aiden_chat_orchestration::parse::{
    ChatCopyKind, ChatForkPosition, ParsedChatCopyRequest, ParsedForkPoint, parse_chat_context_pressure_request,
    parse_chat_copy_request, parse_chat_only_request,
};
use aiden_json::{Object, Value, json};
use aiden_protocol::AttachmentKind;

fn copy(kind: ChatCopyKind) -> ParsedChatCopyRequest {
    ParsedChatCopyRequest { chat_id: "chat-1".to_owned(), kind }
}

fn fork(position: ChatForkPosition, summary: Option<Option<&str>>) -> ParsedChatCopyRequest {
    let at = ParsedForkPoint { message_id: "message-1".to_owned(), position };
    copy(ChatCopyKind::Fork { at, summary: summary.map(|focus| focus.map(str::to_owned)) })
}

/// ts: session command parsers accept only exact bounded chat selectors
#[test]
fn session_command_parsers_accept_only_exact_bounded_chat_selectors() {
    use ChatForkPosition::{After, Before};
    let parsed = |value: Value| parse_chat_copy_request(&value).unwrap();
    assert_eq!(parsed(json!({ "chatId": "chat-1" })), copy(ChatCopyKind::Clone));
    // The legacy selector still means "fork after this reply".
    assert_eq!(parsed(json!({ "chatId": "chat-1", "throughMessageId": "message-1" })), fork(After, None));
    for position in [After, Before] {
        let request = json!({ "chatId": "chat-1", "messageId": "message-1", "position": position.as_str() });
        assert_eq!(parsed(request), fork(position, None));
    }
    // A fork may ask for a summary; blank focus means no focus.
    let focused = json!({
        "chatId": "chat-1", "messageId": "message-1", "position": "after", "summary": { "instructions": "  tests  " }
    });
    assert_eq!(parsed(focused), fork(After, Some(Some("tests"))));
    let blank = json!({ "chatId": "chat-1", "throughMessageId": "message-1", "summary": { "instructions": " " } });
    assert_eq!(parsed(blank), fork(After, Some(None)));
    assert_eq!(parse_chat_only_request(&json!({ "chatId": "chat-1" })).unwrap(), "chat-1");
    assert_eq!(
        parsed(json!({ "chatId": "chat-1", "continueInWorkspaceId": "workspace-2" })),
        copy(ChatCopyKind::ContinueIn { workspace_id: "workspace-2".to_owned() })
    );
    for invalid in [
        // Continuing takes the whole conversation, never a cut or a summary.
        json!({ "chatId": "chat", "continueInWorkspaceId": "workspace-2", "throughMessageId": "message-1" }),
        json!({ "chatId": "chat", "continueInWorkspaceId": "w", "messageId": "message-1", "position": "after" }),
        json!({ "chatId": "chat", "continueInWorkspaceId": "workspace-2", "summary": {} }),
        json!({ "chatId": "chat", "continueInWorkspaceId": "" }),
        json!({ "chatId": "chat", "continueInWorkspaceId": 2 }),
        json!({ "chatId": "chat", "continueInWorkspaceId": "x".repeat(10_000) }),
        json!({ "chatId": "chat", "summary": {} }),
        json!({ "chatId": "chat", "messageId": "m", "position": "after", "summary": true }),
        json!({ "chatId": "chat", "messageId": "m", "position": "after", "summary": { "instructions": 1 } }),
        json!({ "chatId": "chat", "messageId": "m", "position": "after", "summary": { "focus": "x" } }),
        json!({ "chatId": "chat", "messageId": "m", "position": "after", "summary": { "instructions": "x".repeat(1_001) } }),
        Value::Null,
        json!({}),
        json!({ "chatId": "" }),
        json!({ "chatId": "chat", "path": "/tmp/private" }),
        json!({ "chatId": "x".repeat(MAX_CHAT_ID_CHARS + 1) }),
        json!({ "chatId": "chat", "throughMessageId": "" }),
        json!({ "chatId": "chat", "messageId": "message-1" }),
        json!({ "chatId": "chat", "position": "after" }),
        json!({ "chatId": "chat", "messageId": "message-1", "position": "at" }),
        json!({ "chatId": "chat", "messageId": "", "position": "before" }),
        json!({ "chatId": "chat", "throughMessageId": "message-1", "messageId": "message-1", "position": "after" }),
        json!({ "chatId": "chat", "throughMessageId": "message-1", "position": "before" }),
    ] {
        assert!(parse_chat_copy_request(&invalid).is_err(), "{invalid:?}");
    }
}

/// ts: session command exact-key rejection stays bounded for hostile fields
#[test]
fn session_command_exact_key_rejection_stays_bounded_for_hostile_fields() {
    let mut huge = Object::new();
    huge.insert("chatId", json!("chat"));
    let mut many = huge.clone();
    huge.insert("x".repeat(2 * 1024 * 1024), json!(true));
    assert!(parse_chat_only_request(&Value::Object(huge)).unwrap_err().message.len() < 80);
    for index in 0..10_000 {
        many.insert(format!("extra{index}"), json!(true));
    }
    assert!(parse_chat_only_request(&Value::Object(many)).is_err());
}

/// ts: context pressure requests accept a bounded optional draft
#[test]
fn context_pressure_requests_accept_a_bounded_optional_draft() {
    let parsed = |value: Value| parse_chat_context_pressure_request(&value).unwrap();
    let refused = |value: Value| parse_chat_context_pressure_request(&value).unwrap_err().message;
    let bare = parsed(json!({ "chatId": "chat-1" }));
    assert_eq!((bare.chat_id.as_str(), bare.draft_text.as_deref()), ("chat-1", None));
    assert_eq!(parsed(json!({ "chatId": "chat-1", "draftText": "hello" })).draft_text.as_deref(), Some("hello"));
    refused(json!({}));
    refused(json!({ "chatId": "chat-1", "extra": 1 }));
    refused(json!({ "chatId": "chat-1", "draftText": 42 }));
    refused(json!({ "chatId": "chat-1", "draftText": "x".repeat(65_537) }));
    // A live composer selection and pending attachments ride along so the projection prices what
    // the next send will actually carry.
    let live = parsed(json!({
        "chatId": "chat-1",
        "draftText": "sum this",
        "providerId": "openai",
        "modelId": "gpt-5",
        "attachments": [
            { "id": "a1", "name": "notes.txt", "kind": "text", "mimeType": "text/plain", "textLength": 120 },
            { "id": "a2", "name": "shot.png", "kind": "image", "mimeType": "image/png" },
            { "id": "a3", "name": "book.pdf", "kind": "document", "mimeType": "application/pdf", "textLength": 9 }
        ]
    }));
    assert_eq!((live.provider_id.as_deref(), live.model_id.as_deref()), (Some("openai"), Some("gpt-5")));
    let attachments: Vec<_> =
        live.attachments.unwrap().into_iter().map(|a| (a.id, a.name, a.kind, a.mime_type, a.text_length)).collect();
    let own = str::to_owned;
    assert_eq!(
        attachments,
        [
            (own("a1"), own("notes.txt"), AttachmentKind::Text, own("text/plain"), Some(120)),
            (own("a2"), own("shot.png"), AttachmentKind::Image, own("image/png"), None),
            // main/handlers/chat-session-params.ts:163 (v0.75.0) takes PDFs too.
            (own("a3"), own("book.pdf"), AttachmentKind::Document, own("application/pdf"), Some(9)),
        ]
    );
    refused(json!({ "chatId": "chat-1", "attachments": "no" }));
    // An empty live selection must not shadow the chat's saved provider/model.
    let empty = parsed(json!({ "chatId": "chat-1", "providerId": "", "modelId": "" }));
    assert_eq!((empty.provider_id, empty.model_id), (None, None));
    let half = parsed(json!({ "chatId": "chat-1", "providerId": "openai", "modelId": "" }));
    assert_eq!((half.provider_id.as_deref(), half.model_id), (Some("openai"), None));
    // Each text length is individually allowed, but the draft as a whole keeps the 16 MiB
    // aggregate the composer enforces.
    let text = |id: &str, length: i64| json!({ "id": id, "name": format!("{id}.txt"), "kind": "text", "mimeType": "text/plain", "textLength": length });
    let with = |attachments: Vec<Value>| json!({ "chatId": "chat-1", "attachments": attachments });
    let half_budget = 8 * 1024 * 1024;
    let fits = parsed(with(vec![text("a", half_budget), text("b", half_budget)]));
    assert_eq!(fits.attachments.map(|list| list.len()), Some(2));
    let full = (0..20).map(|index| text(&format!("a{index}"), 16 * 1024 * 1024)).collect();
    assert!(refused(with(full)).contains("Invalid attachments"));
    refused(with(vec![text("a", half_budget), text("b", half_budget + 1)]));
    refused(with(vec![json!({ "id": "a1", "name": "x", "kind": "file", "mimeType": "text/plain" })]));
    refused(with(vec![text("a1", -1)]));
}

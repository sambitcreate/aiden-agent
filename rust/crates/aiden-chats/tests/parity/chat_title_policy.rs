//! port-of: main/services/chat-title-policy.test.ts
//!
//! The pure title policy cases. The title request and title service cases live in
//! `aiden-chat-orchestration/tests/parity/chat_title_policy.rs`.

use aiden_chats::contracts::{MAX_CHAT_TITLE_LENGTH, can_replace_generated_chat_title, derive_chat_title_seed};
use aiden_chats::title::{
    TitlePromptInput, assert_rename_allowed_from_chat, build_chat_rename_prompt, build_chat_title_prompt,
    sanitize_generated_chat_title,
};
use aiden_composer_core::text_quotes::{QuoteRole, QuoteSource, TextQuote, format_text_quotes_for_prompt};
use aiden_json::{Object, Value, json};

fn attachment(kind: &str, name: &str) -> Value {
    json!({
        "id": format!("attachment-{kind}"),
        "name": name,
        "mimeType": if kind == "image" { "image/png" } else { "text/plain" },
        "kind": kind,
        "size": 123
    })
}

/// ts: derives an immediate, sidebar-safe title from the first prompt
#[test]
fn derives_an_immediate_sidebar_safe_title_from_the_first_prompt() {
    assert_eq!(
        derive_chat_title_seed(&json!({ "content": "  Fix   reconnect\n failures after restart  " })),
        "Fix reconnect failures after restart"
    );
    let long = derive_chat_title_seed(&json!({ "content": "a".repeat(80) }));
    assert_eq!(long.chars().count(), MAX_CHAT_TITLE_LENGTH);
    assert!(long.ends_with("..."));
}

/// ts: uses attachment names when the first prompt has no text
#[test]
fn uses_attachment_names_when_the_first_prompt_has_no_text() {
    assert_eq!(
        derive_chat_title_seed(&json!({ "content": "", "attachments": [attachment("image", "dashboard.png")] })),
        "Image: dashboard.png"
    );
    assert_eq!(
        derive_chat_title_seed(&json!({ "content": "", "attachments": [attachment("text", "trace.txt")] })),
        "File: trace.txt"
    );
    assert_eq!(derive_chat_title_seed(&json!({ "content": "" })), "New agent");
}

/// ts: only considers the default or original seed replaceable
#[test]
fn only_considers_the_default_or_original_seed_replaceable() {
    assert!(can_replace_generated_chat_title("New agent", "Investigate reconnects"));
    assert!(can_replace_generated_chat_title("New Agent", "Investigate reconnects"));
    assert!(can_replace_generated_chat_title("New chat", "Investigate reconnects"));
    assert!(can_replace_generated_chat_title("Investigate reconnects", "Investigate reconnects"));
    assert!(!can_replace_generated_chat_title("Keep my title", "Investigate reconnects"));
}

/// ts: normalizes plain, prefixed, JSON, and fenced title responses
#[test]
fn normalizes_plain_prefixed_json_and_fenced_title_responses() {
    assert_eq!(
        sanitize_generated_chat_title("\"Reconnect Failures After Restart.\"").as_deref(),
        Some("Reconnect Failures After Restart")
    );
    assert_eq!(
        sanitize_generated_chat_title("Title: Fix reconnect spinner!").as_deref(),
        Some("Fix reconnect spinner")
    );
    assert_eq!(
        sanitize_generated_chat_title("{\"title\":\"Improve chat naming\"}").as_deref(),
        Some("Improve chat naming")
    );
    assert_eq!(
        sanitize_generated_chat_title("```json\n{\"title\":\"Improve chat naming\"}\n```").as_deref(),
        Some("Improve chat naming")
    );
    assert_eq!(sanitize_generated_chat_title("Primary title\nExtra explanation").as_deref(), Some("Primary title"));
    assert_eq!(sanitize_generated_chat_title("  ```  "), None);
}

/// ts: builds the concise coding-title prompt with attachment metadata
#[test]
fn builds_the_concise_coding_title_prompt_with_attachment_metadata() {
    let attachments = [attachment("image", "sidebar.png")];
    let prompt = build_chat_title_prompt(TitlePromptInput {
        content: "Tighten the chat sidebar",
        attachments: Some(&attachments),
        grabbed_elements: None,
    });
    assert!(prompt.contains("3-8 words"));
    assert!(prompt.contains("Tighten the chat sidebar"));
    assert!(prompt.contains("sidebar.png (image/png, 123 bytes)"));
}

/// ts: builds a bounded rename prompt from the original request and recent conversation
#[test]
fn builds_a_bounded_rename_prompt_from_the_original_request_and_recent_conversation() {
    let attachments = [attachment("image", "sidebar.png")];
    let mut messages = vec![json!({
        "id": "system",
        "role": "system",
        "content": "Hidden system instructions",
        "createdAt": 1
    })];
    messages.push(json!({
        "id": "user-1",
        "role": "user",
        "content": "Add an on-device chat rename action",
        "attachments": attachments,
        "createdAt": 2
    }));
    for index in 0..10 {
        messages.push(json!({
            "id": format!("assistant-{index}"),
            "role": "assistant",
            "content": format!("Implementation detail {index} \u{1F9E9} ").repeat(1_000),
            "createdAt": 3 + index
        }));
    }
    messages.push(json!({
        "id": "user-2",
        "role": "user",
        "content": "Keep manual renames safe when generation finishes",
        "createdAt": 20
    }));

    let prompt = build_chat_rename_prompt(&messages);
    assert!(prompt.contains("Add an on-device chat rename action"));
    assert!(prompt.contains("Image: sidebar.png"));
    assert!(prompt.contains("Keep manual renames safe when generation finishes"));
    assert!(!prompt.contains("Hidden system instructions"));
    assert!(prompt.len() <= 16_384);
}

/// ts: renderer renames refuse a design-owned chat only when asked to
#[test]
fn renderer_renames_refuse_a_design_owned_chat_only_when_asked_to() {
    let design_chat: Object =
        json!({ "owner": { "kind": "design-project", "projectId": "project-1" } }).as_object().cloned().unwrap();
    let error = assert_rename_allowed_from_chat(&design_chat, true).unwrap_err();
    assert!(error.contains("belongs to another Aiden feature"));
    // The owning feature renames through the shared service without the option.
    assert_rename_allowed_from_chat(&design_chat, false).unwrap();
    assert_rename_allowed_from_chat(&Object::new(), true).unwrap();
}

/// rust-only: Electron names such a chat `<quoted-excerpts>`
#[test]
fn a_title_starts_from_the_words_and_not_from_how_a_quote_is_framed() {
    let quote = TextQuote {
        id: "q".to_owned(),
        source: QuoteSource::Message { role: QuoteRole::Assistant, message_id: None },
        text: "Retry forever.".to_owned(),
        truncated: false,
    };
    let with_words = format_text_quotes_for_prompt(std::slice::from_ref(&quote), "Why forever?");
    let with_words = json!({ "role": "user", "content": with_words });
    assert_eq!(derive_chat_title_seed(&with_words), "Why forever?");
    let alone = format_text_quotes_for_prompt(&[quote], "");
    assert_eq!(derive_chat_title_seed(&json!({ "content": alone })), "Retry forever.");
    let prompt = build_chat_rename_prompt(&[with_words]);
    assert!(prompt.contains("User: Why forever?"), "{prompt}");
}

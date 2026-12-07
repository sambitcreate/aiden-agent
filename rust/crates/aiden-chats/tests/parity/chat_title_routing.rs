//! port-of: main/services/chat-title-routing.test.ts

use aiden_chats::title::{ChatTitleRoute, resolve_chat_title_route};
use aiden_json::{Value, json};

fn status(state: &str) -> Value {
    json!({
        "id": "apple-foundation-models",
        "label": "Apple Foundation Models",
        "state": state,
        "detail": state,
        "local": true,
        "titleOnly": true,
        "retryable": state == "model_preparing"
    })
}

/// ts: automatic prefers Apple only while the native connection is ready
#[test]
fn automatic_prefers_apple_only_while_the_native_connection_is_ready() {
    assert_eq!(resolve_chat_title_route("automatic", Some(&status("ready"))), ChatTitleRoute::AppleFoundationModels);
    assert_eq!(resolve_chat_title_route("automatic", Some(&status("model_preparing"))), ChatTitleRoute::ChatModel);
    assert_eq!(resolve_chat_title_route("automatic", None), ChatTitleRoute::ChatModel);
}

/// ts: Apple-only mode never falls through to a network chat model
#[test]
fn apple_only_mode_never_falls_through_to_a_network_chat_model() {
    assert_eq!(
        resolve_chat_title_route("apple-foundation-models", Some(&status("ready"))),
        ChatTitleRoute::AppleFoundationModels
    );
    assert_eq!(resolve_chat_title_route("apple-foundation-models", Some(&status("error"))), ChatTitleRoute::SeedOnly);
    assert_eq!(resolve_chat_title_route("apple-foundation-models", None), ChatTitleRoute::SeedOnly);
}

/// ts: chat-model mode ignores the native connection
#[test]
fn chat_model_mode_ignores_the_native_connection() {
    assert_eq!(resolve_chat_title_route("chat-model", Some(&status("ready"))), ChatTitleRoute::ChatModel);
}

//! port-of: renderer/shared/chat-visibility.test.ts

use aiden_chats::contracts::{chat_run_refusal, chat_surface, is_user_visible_chat, parse_chat_owner_v1};
use aiden_json::{Value, json};

fn surface(chat: &Value) -> &'static str {
    chat_surface(chat.as_object().unwrap())
}

fn visible(chat: &Value) -> bool {
    is_user_visible_chat(chat.as_object().unwrap())
}

fn refusal(chat: &Value) -> Option<&'static str> {
    chat_run_refusal(chat.as_object().unwrap())
}

fn owner() -> Value {
    json!({ "kind": "design-project", "projectId": "project-1" })
}

/// ts: feature ownership wins over every other chat identity
#[test]
fn feature_ownership_wins_over_every_other_chat_identity() {
    assert_eq!(surface(&json!({ "workspaceId": "workspace-1", "owner": owner() })), "feature");
    assert_eq!(surface(&json!({ "workspaceId": "assistant", "owner": owner() })), "feature");
    assert!(!visible(&json!({ "workspaceId": "workspace-1", "owner": owner() })));
}

/// ts: bots, the Assistant workspace and legacy chats keep their existing surfaces
#[test]
fn bots_the_assistant_workspace_and_legacy_chats_keep_their_existing_surfaces() {
    assert_eq!(surface(&json!({ "workspaceId": "workspace-1" })), "regular");
    // Legacy chats without a workspace belong to the default workspace.
    assert_eq!(surface(&json!({})), "regular");
    assert_eq!(surface(&json!({ "workspaceId": "assistant" })), "assistant");
    assert_eq!(surface(&json!({ "workspaceId": "workspace-1", "botId": "bot-1" })), "bot");
    assert!(visible(&json!({ "workspaceId": "workspace-1" })));
    assert!(!visible(&json!({ "workspaceId": "assistant" })));
    assert!(!visible(&json!({ "workspaceId": "workspace-1", "botId": "bot-1" })));
}

/// ts: the owner parser accepts only the exact design-project shape
#[test]
fn the_owner_parser_accepts_only_the_exact_design_project_shape() {
    assert_eq!(parse_chat_owner_v1(&owner()).unwrap(), owner());
    for value in [
        Value::Null,
        Value::from("design-project"),
        Value::Array(vec![]),
        json!({ "kind": "design-project" }),
        json!({ "kind": "bot", "projectId": "project-1" }),
        json!({ "kind": "design-project", "projectId": "" }),
        json!({ "kind": "design-project", "projectId": "../escape" }),
        json!({ "kind": "design-project", "projectId": "x".repeat(129) }),
        json!({ "kind": "design-project", "projectId": "project-1", "extra": true }),
    ] {
        assert_eq!(parse_chat_owner_v1(&value), None, "{value:?}");
    }
}

/// ts: a Bot identity cannot override ownership, and an Assistant workspace chat with a Bot stays a Bot
#[test]
fn a_bot_identity_cannot_override_ownership_and_an_assistant_workspace_chat_with_a_bot_stays_a_bot() {
    assert_eq!(surface(&json!({ "workspaceId": "workspace-1", "botId": "bot-1", "owner": owner() })), "feature");
    assert!(!visible(&json!({ "botId": "bot-1", "owner": owner() })));
    assert_eq!(surface(&json!({ "workspaceId": "assistant", "botId": "bot-1" })), "bot");
}

/// ts: the owner project id is bounded to 128 characters and must start with a letter or digit
#[test]
fn the_owner_project_id_is_bounded_to_128_characters_and_must_start_with_a_letter_or_digit() {
    let longest = format!("a{}", "b".repeat(127));
    assert_eq!(
        parse_chat_owner_v1(&json!({ "kind": "design-project", "projectId": longest })).unwrap(),
        json!({ "kind": "design-project", "projectId": longest })
    );
    assert_eq!(
        parse_chat_owner_v1(&json!({ "kind": "design-project", "projectId": "9a.b-c_d" })).unwrap(),
        json!({ "kind": "design-project", "projectId": "9a.b-c_d" })
    );
    let mut rejected = vec![
        ".hidden".to_owned(),
        "-flag".to_owned(),
        "_under".to_owned(),
        "a/b".to_owned(),
        "a b".to_owned(),
        "a\nb".to_owned(),
    ];
    rejected.push(format!("a{}", "b".repeat(128)));
    for project_id in rejected {
        assert_eq!(
            parse_chat_owner_v1(&json!({ "kind": "design-project", "projectId": project_id })),
            None,
            "{project_id:?}"
        );
    }
}

/// ts: a feature-owned chat is refused as an ordinary agent run, with the retired-feature message
#[test]
fn a_feature_owned_chat_is_refused_as_an_ordinary_agent_run_with_the_retired_feature_message() {
    let message = "This conversation belongs to a feature that is no longer available.";
    assert_eq!(refusal(&json!({ "workspaceId": "workspace-1", "owner": owner() })), Some(message));
    // Ownership still wins when the chat also names the Assistant workspace.
    assert_eq!(refusal(&json!({ "workspaceId": "assistant", "owner": owner() })), Some(message));
}

/// ts: ordinary, Assistant, Bot and legacy chats may run
#[test]
fn ordinary_assistant_bot_and_legacy_chats_may_run() {
    assert_eq!(refusal(&json!({ "workspaceId": "workspace-1" })), None);
    assert_eq!(refusal(&json!({})), None);
    assert_eq!(refusal(&json!({ "workspaceId": "assistant" })), None);
    assert_eq!(refusal(&json!({ "workspaceId": "workspace-1", "botId": "bot-1" })), None);
    assert_eq!(refusal(&json!({ "workspaceId": "workspace-1", "ephemeral": true })), None);
}

/// ts: ephemeral chats stay hidden from user-visible listings while allowing ordinary runs
#[test]
fn ephemeral_chats_stay_hidden_from_user_visible_listings_while_allowing_ordinary_runs() {
    assert_eq!(surface(&json!({ "workspaceId": "workspace-1", "ephemeral": true })), "ephemeral");
    assert!(!visible(&json!({ "workspaceId": "workspace-1", "ephemeral": true })));
    assert_eq!(surface(&json!({ "workspaceId": "workspace-1", "ephemeral": false })), "regular");
    assert!(visible(&json!({ "workspaceId": "workspace-1", "ephemeral": false })));
    // Higher-precedence identities still win over ephemeral.
    assert_eq!(surface(&json!({ "workspaceId": "workspace-1", "owner": owner(), "ephemeral": true })), "feature");
    assert_eq!(surface(&json!({ "workspaceId": "workspace-1", "botId": "bot-1", "ephemeral": true })), "bot");
    assert_eq!(surface(&json!({ "workspaceId": "assistant", "ephemeral": true })), "assistant");
}

/// ts: a malformed owner the parser rejects still refuses the run: fail closed
#[test]
fn a_malformed_owner_the_parser_rejects_still_refuses_the_run_fail_closed() {
    // The store never loads such a chat (its meta fails validation), but the run guard must not
    // depend on that: any present owner refuses.
    for malformed in [
        json!({ "kind": "bot", "projectId": "project-1" }),
        json!({ "kind": "design-project" }),
        Value::from("design-project"),
        Value::Null,
    ] {
        assert_eq!(parse_chat_owner_v1(&malformed), None, "{malformed:?}");
        let chat = json!({ "workspaceId": "workspace-1", "owner": malformed });
        assert_eq!(refusal(&chat), Some("This conversation belongs to a feature that is no longer available."));
    }
}

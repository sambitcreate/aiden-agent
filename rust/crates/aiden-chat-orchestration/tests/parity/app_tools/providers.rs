//! `aiden_manage_providers`.

use std::sync::Arc;

use aiden_app_proposals::provider_edit_digest;
use aiden_chat_orchestration::app_tools::providers::{ProviderManagePort, aiden_manage_providers_tool};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

use super::{Reply, answer, refused, text};

struct Port;

fn saved() -> Value {
    json!({ "id": "custom:lab-1", "label": "Lab", "kind": "openai", "baseUrl": "https://lab.example/v1", "needsKey": true, "models": ["a", "b"] })
}

impl ProviderManagePort for Port {
    fn list_providers(&self) -> Result<Vec<Value>, String> {
        Ok(vec![
            json!({ "id": "x", "label": "X", "kind": "openai", "baseUrl": "https://u:hunter2@x.example/v1", "models": [] }),
        ])
    }
    fn stored_provider(&self, id: &str) -> Result<Option<Value>, String> {
        Ok((id == "custom:lab-1").then(saved))
    }
    fn model_settings(&self) -> Result<Value, String> {
        Ok(json!({ "pinnedModels": [], "hiddenModelsByProvider": {} }))
    }
    fn on_mac(&self) -> bool {
        false
    }
}

#[test]
fn a_moved_provider_needs_a_new_key_and_an_unmoved_one_does_not() {
    let reply = Reply::new();
    let tool = aiden_manage_providers_tool(Arc::clone(&reply.turn), Arc::new(Port));
    let edit = |field: &str, value: &str| {
        let mut args = json!({ "action": "propose_edit_custom", "providerId": "custom:lab-1" });
        args.as_object_mut().unwrap().insert(field, value.into());
        answer(&tool, args)
    };
    let renamed = edit("label", "Lab 2");
    let card = reply.card(&renamed);
    assert_eq!((card.secret_fields[0].required, card.warnings.len()), (Some(false), 0));
    assert_eq!(text(&reply.payload(&renamed), "editOfDigest"), provider_edit_digest(&saved()));
    for (field, value) in [("baseUrl", "https://other.example/v1"), ("kind", "anthropic")] {
        let card = reply.card(&edit(field, value));
        assert_eq!((card.secret_fields[0].required, card.warnings.len()), (Some(true), 1));
        assert_eq!(card.remote_supported, Some(false));
    }
}

#[test]
fn keys_in_an_address_are_refused_and_never_listed() {
    let reply = Reply::new();
    let tool = aiden_manage_providers_tool(Arc::clone(&reply.turn), Arc::new(Port));
    refused(
        &tool,
        json!({ "action": "propose_add_custom", "label": "Bad", "baseUrl": "https://u:p@x.example/v1" }),
        "must not contain embedded credentials",
    );
    assert!(!aiden_json::to_string(&answer(&tool, json!({ "action": "list" }))).contains("hunter2"));
}

#[test]
fn model_preferences_are_the_one_provider_card_a_phone_may_approve() {
    let reply = Reply::new();
    let tool = aiden_manage_providers_tool(Arc::clone(&reply.turn), Arc::new(Port));
    let propose = |field: &str, value: Value| {
        let mut args = json!({ "action": "propose_settings" });
        args.as_object_mut().unwrap().insert(field, value);
        args
    };
    refused(&tool, json!({ "action": "propose_settings" }), "Provide pinnedModels");
    refused(&tool, propose("hiddenModelsByProvider", json!({ "openai": ["*"] })), "\"*\" is not supported");
    refused(&tool, propose("chatTitleProviderId", "apple-foundation-models".into()), "only available on macOS");
    let out = answer(&tool, propose("chatTitleProviderId", Value::Null));
    assert_eq!(reply.card(&out).remote_supported, Some(true));
    assert_eq!(reply.payload(&out), json!({ "chatTitleProviderId": null }));
}

//! `main/services/system-proposals-tool.test.ts`.

use std::sync::{Arc, Mutex};

use aiden_app_proposals::ProposalKind;
use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::system::{
    SearchProviderState, ShortcutPreview, SystemProposalsPort, UpdateState, aiden_system_proposals_tool,
};
use aiden_json::{Value, json};
use aiden_limits::spending::SpendingLimitsSettings;
use pretty_assertions::assert_eq;

use super::{Reply, answer, refused, text};

#[derive(Default)]
struct Port {
    search: Mutex<SearchProviderState>,
    route: Mutex<Vec<String>>,
}

impl SystemProposalsPort for Port {
    fn status(&self) -> Result<Value, String> {
        Ok(json!({ "spendingLimits": { "chatUsd": 5 } }))
    }
    fn spending_limits(&self) -> Result<SpendingLimitsSettings, String> {
        Ok(SpendingLimitsSettings { chat_usd: Some(5.0), ..SpendingLimitsSettings::default() })
    }
    fn preview_shortcut(&self, mutation: &Value) -> Result<ShortcutPreview, String> {
        let displaced = if mutation.get("replace").is_some() { vec!["Focus composer".to_owned()] } else { vec![] };
        Ok(ShortcutPreview {
            binding: mutation.get("binding").and_then(Value::as_str).map(str::to_owned),
            command_title: "Toggle Quick Chat".to_owned(),
            is_global: true,
            displaced,
        })
    }
    fn search_provider(&self, _id: &str) -> Result<SearchProviderState, String> {
        Ok(self.search.lock().unwrap().clone())
    }
    fn active_search_providers(&self) -> Result<Vec<String>, String> {
        Ok(self.route.lock().unwrap().clone())
    }
    fn app_update(&self, _trigger: bool, _signal: Option<&AbortSignal>) -> Result<UpdateState, String> {
        Ok(UpdateState {
            supported: true,
            status: "ready".to_owned(),
            version: Some("0.74.0".to_owned()),
            current_version: "0.73.0".to_owned(),
            can_install_now: true,
            needs_password: false,
        })
    }
}

fn port() -> Arc<Port> {
    let port = Port::default();
    *port.search.lock().unwrap() =
        SearchProviderState { visible: true, adapter_available: true, ..SearchProviderState::default() };
    Arc::new(port)
}

#[test]
fn spending_cards_keep_what_was_not_mentioned_and_work_from_a_phone() {
    let reply = Reply::new();
    let tool = aiden_system_proposals_tool(Arc::clone(&reply.turn), port());
    refused(&tool, json!({ "action": "propose_spending_limit" }), "at least one spending limit");
    refused(&tool, json!({ "action": "propose_spending_limit", "chatUsd": 0 }), "Invalid spending limits");
    let out = answer(&tool, json!({ "action": "propose_spending_limit", "botMonthUsd": 50, "monthStartDay": 1 }));
    let card = reply.card(&out);
    assert_eq!((card.kind, card.remote_supported), (ProposalKind::SystemSpending, Some(true)));
    assert_eq!(
        reply.payload(&out),
        json!({ "spendingLimits": { "chatUsd": 5, "botMonthUsd": 50, "monthStartDay": 1 } })
    );
    let out = answer(&tool, json!({ "action": "propose_spending_limit", "chatUsd": null }));
    assert_eq!(reply.payload(&out), json!({ "spendingLimits": {} }));
}

#[test]
fn a_shortcut_card_names_what_it_displaces_and_stays_on_this_computer() {
    let reply = Reply::new();
    let tool = aiden_system_proposals_tool(Arc::clone(&reply.turn), port());
    refused(
        &tool,
        json!({ "action": "propose_shortcut", "commandId": "not.a.command", "binding": "Command+J" }),
        "Unknown shortcut command",
    );
    let out = answer(
        &tool,
        json!({ "action": "propose_shortcut", "commandId": "quickChat.toggle", "binding": "Command+Alt+K", "replaceConflict": true }),
    );
    let card = reply.card(&out);
    assert_eq!((card.kind, card.remote_supported), (ProposalKind::SystemShortcut, Some(false)));
    assert!(card.warnings[0].contains("Focus composer"));
}

#[test]
fn a_custom_search_address_is_checked_and_never_leaves_this_computer() {
    let (reply, port) = (Reply::new(), port());
    let tool = aiden_system_proposals_tool(Arc::clone(&reply.turn), port.clone());
    let search = |fields: Value| {
        let mut args = json!({ "action": "propose_web_search_config" });
        for (name, value) in fields.as_object().unwrap() {
            args.as_object_mut().unwrap().insert(name.as_str(), value.clone());
        }
        args
    };
    refused(&tool, search(json!({ "endpoint": "https://search.example.com" })), "Specify providerId");
    for (provider, endpoint, words) in [
        ("brave", "https://search.example.com", "does not accept a custom endpoint"),
        ("searxng", "https://user:secret@search.example.com", "Do not embed API keys"),
        ("searxng", "file:///etc/passwd", "must use http:// or https://"),
        ("searxng", "https://search.example.com/?q=1", "must not contain query parameters"),
    ] {
        refused(&tool, search(json!({ "providerId": provider, "endpoint": endpoint })), words);
    }
    let shown = |fields: Value| reply.card(&answer(&tool, search(fields)));

    let card = shown(json!({ "providerId": "searxng", "endpoint": "http://192.168.1.50:8080" }));
    assert_eq!(card.remote_supported, Some(false));
    assert!(card.warnings.iter().any(|warning| warning.contains("unencrypted")));

    let card = shown(json!({ "providerId": "brave", "setActiveProvider": true }));
    assert_eq!(card.remote_supported, Some(true));
    assert_eq!((card.secret_fields[0].key.as_str(), card.secret_fields[0].required), ("apiKey", Some(true)));

    // A saved key belongs to its address, so moving it asks again; re-keying stays here too.
    {
        let mut state = port.search.lock().unwrap();
        (state.has_credential, state.endpoint) = (true, Some("http://192.168.1.50:8080".to_owned()));
    }
    let card = shown(json!({ "providerId": "searxng", "endpoint": "https://search.example.com" }));
    assert!(card.warnings.iter().any(|warning| warning.contains("saved API key")));
    let card = shown(json!({ "providerId": "firecrawl", "requestApiKey": true }));
    assert_eq!((card.remote_supported, card.secret_fields[0].key.as_str()), (Some(false), "apiKey"));

    // Turning search on without naming a provider keeps the custom route it already has.
    *port.route.lock().unwrap() = vec!["firecrawl".to_owned()];
    assert_eq!(shown(json!({ "webSearchEnabled": true })).remote_supported, Some(false));
}

#[test]
fn a_ready_update_becomes_a_restart_card_for_that_version() {
    let reply = Reply::new();
    let tool = aiden_system_proposals_tool(Arc::clone(&reply.turn), port());
    let out = answer(&tool, json!({ "action": "check_app_update" }));
    assert_eq!(text(&out, "status"), "proposal_shown");
    let card = reply.card(&out);
    assert_eq!((card.kind, card.remote_supported), (ProposalKind::SystemUpdateRestart, Some(false)));
    assert_eq!(reply.payload(&out), json!({ "expectedVersion": "0.74.0" }));
}

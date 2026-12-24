//! `main/services/bot-bridge-tool.test.ts`, the tool's own part.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_app_proposals::ProposalKind;
use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::bots::{BotBridgePort, aiden_bots_tool};
use aiden_chat_orchestration::app_tools::chats::Privilege;
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

use super::{Reply, answer, call, is_outside, refused, text};

type Signal<'a> = Option<&'a AbortSignal>;

#[derive(Default)]
struct Port {
    paused: Mutex<Vec<(String, bool)>>,
    full_accepted: AtomicBool,
}

impl BotBridgePort for Port {
    fn list(&self, _: Signal<'_>) -> Result<Vec<Value>, String> {
        Ok(vec![json!({ "id": "bot-1", "name": "Researcher", "paused": false })])
    }
    fn inspect(&self, id: &str, _: bool, _: Signal<'_>) -> Result<Option<Value>, String> {
        Ok(match id {
            "bot-1" => Some(json!({ "id": id, "name": "Researcher", "accessMode": "custom" })),
            "bot-full" => Some(json!({ "id": id, "name": "Chief", "accessMode": "full" })),
            _ => None,
        })
    }
    fn message(&self, id: &str, _: &str, _: Signal<'_>) -> Result<Value, String> {
        Ok(json!({ "botId": id, "submissionId": "sub-1", "queued": true }))
    }
    fn set_paused(&self, id: &str, paused: bool, _: Signal<'_>) -> Result<Value, String> {
        self.paused.lock().unwrap().push((id.to_owned(), paused));
        Ok(json!({ "botId": id, "paused": paused }))
    }
    fn can_offer_full_access(&self) -> Result<bool, String> {
        Ok(self.full_accepted.load(Ordering::SeqCst))
    }
    fn eligible_mcp_server(&self, id: &str) -> Result<Option<Value>, String> {
        Ok((id == "mcp-linear").then(|| {
            json!({ "id": id, "name": "Linear", "transport": "http", "url": "https://mcp.linear.app/mcp", "headers": { "Authorization": "marker" } })
        }))
    }
}

#[test]
fn a_chat_without_access_controls_no_bot() {
    let (reply, port) = (Reply::new(), Arc::new(Port::default()));
    let tool = aiden_bots_tool(Arc::clone(&reply.turn), Privilege::None, "darwin", port.clone());
    for action in ["message", "pause", "resume"] {
        refused(&tool, json!({ "action": action, "botId": "bot-1", "text": "hi" }), "unavailable from a read-only");
    }
    assert!(port.paused.lock().unwrap().is_empty());
    let tool = aiden_bots_tool(Arc::clone(&reply.turn), Privilege::Ask, "darwin", port.clone());
    call(&tool, json!({ "action": "pause", "botId": "bot-1" })).unwrap();
    assert_eq!(*port.paused.lock().unwrap(), [("bot-1".to_owned(), true)]);
    let sent = call(&tool, json!({ "action": "message", "botId": "bot-1", "text": "Check arXiv" })).unwrap();
    assert!(is_outside(&sent));
}

#[test]
fn full_access_is_offered_only_after_its_notice_and_never_by_default() {
    let (reply, port) = (Reply::new(), Arc::new(Port::default()));
    let tool = aiden_bots_tool(Arc::clone(&reply.turn), Privilege::Ask, "darwin", port.clone());
    let create = || json!({ "action": "propose_create", "name": "Triage", "instructions": "Watch issues.", "enableWebSearch": true, "avatarShape": "skull" });
    let out = answer(&tool, create());
    let card = reply.card(&out);
    assert_eq!((card.kind, card.remote_supported), (ProposalKind::BotCreate, Some(false)));
    assert!(card.scope_options.is_empty());
    let payload = reply.payload(&out);
    assert_eq!(payload.get("avatar"), Some(&json!({ "version": 1, "shape": "orb", "color": "sky" })));
    assert_eq!(payload.get("enableShell"), Some(&Value::Bool(false)));

    port.full_accepted.store(true, Ordering::SeqCst);
    let out = answer(&tool, create());
    let card = reply.card(&out);
    let ids: Vec<&str> = card.scope_options.iter().map(|scope| scope.id.as_str()).collect();
    assert_eq!((ids, card.default_scope_id.as_deref()), (vec!["custom", "full"], Some("custom")));
    assert_eq!(text(&reply.payload(&out), "accessMode"), "custom");
}

#[test]
fn a_grant_pins_the_server_and_needs_a_limited_bot() {
    let reply = Reply::new();
    let tool = aiden_bots_tool(Arc::clone(&reply.turn), Privilege::Ask, "darwin", Arc::new(Port::default()));
    let grant = |bot: &str, server: &str| json!({ "action": "propose_mcp_grant", "botId": bot, "mcpServerId": server });
    refused(&tool, grant("bot-1", "mcp-off"), "not eligible/enabled for Bots");
    assert_eq!(text(&answer(&tool, grant("bot-full", "mcp-linear")), "status"), "already_covered");
    let out = answer(&tool, grant("bot-1", "mcp-linear"));
    let card = reply.card(&out);
    assert_eq!((card.kind, card.remote_supported), (ProposalKind::BotMcpGrant, Some(false)));
    let payload = reply.payload(&out);
    assert_eq!(text(&payload, "expectedUrl"), "https://mcp.linear.app/mcp");
    assert_ne!(text(&payload, "expectedHeadersDigest"), text(&payload, "expectedEnvDigest"));
    // The digest stands in for the headers; they are never stored on the card.
    assert!(!aiden_json::to_string(&payload).contains("marker"));
    assert_eq!(reply.shown(), 1);
}

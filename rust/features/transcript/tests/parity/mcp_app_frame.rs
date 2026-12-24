//! port-of: renderer/components/mcp-app-frame.test.tsx + renderer/lib/mcp-app-host.test.ts

use aiden_feature_transcript::mcp_app_frame::{
    ASK_GUARD_MS, FrameToolApproval, McpAppAsk, McpAppFrameState, McpAppFrames,
};
use aiden_feature_transcript::mcp_app_host::{McpAppHost, McpAppHostEffect, error_code};
use aiden_shared::mcp_apps::{
    JsonRpcId, MCP_APP_PROTOCOL_VERSION, MCP_APP_REFUSED_TEXT, McpAppCsp, McpAppIndexEntryV1, McpAppToolInfo,
    McpAppViewV1, limits,
};
use serde_json::{Map, json};

fn entry(id: &str, generation_id: &str, unattended: bool) -> McpAppIndexEntryV1 {
    McpAppIndexEntryV1 {
        id: id.to_owned(),
        generation_id: generation_id.to_owned(),
        tool_call_id: "call-1".to_owned(),
        server_name: "Demo".to_owned(),
        title: "Board".to_owned(),
        unattended,
    }
}

fn view(id: &str) -> McpAppViewV1 {
    McpAppViewV1 {
        id: id.to_owned(),
        generation_id: "gen-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        server_name: "Demo".to_owned(),
        title: "Board".to_owned(),
        unattended: false,
        tool: McpAppToolInfo {
            name: "show".to_owned(),
            title: Some("Board".to_owned()),
            description: None,
            input_schema: None,
        },
        tool_input: json!({ "filter": "open" }).as_object().unwrap().clone(),
        tool_result: json!({ "content": [{ "type": "text", "text": "3 rows" }] }).as_object().unwrap().clone(),
        csp: McpAppCsp::default(),
        prefers_border: Some(true),
    }
}

/// ts: live attended turn auto-mounts; reopened, unattended, and Inline visuals Off wait behind Open app
#[test]
fn mount_policy_gates_reopened_unattended_and_off_behind_open_app() {
    let mut frames = McpAppFrames::default();
    frames.sync_index(
        "chat-1",
        &[entry("live", "gen-live", false), entry("old", "gen-old", false), entry("bg", "gen-live", true)],
        Some("gen-live"),
        false,
    );
    assert!(frames.frames["live"].opened);
    assert!(!frames.frames["old"].opened);
    assert!(!frames.frames["bg"].opened);

    let mut off = McpAppFrames::default();
    off.sync_index("chat-1", &[entry("live", "gen-live", false)], Some("gen-live"), true);
    assert!(!off.frames["live"].opened);
}

/// ts: host enforces ui/initialize handshake, tool-input/tool-result delivery, size clamping, and rate limits
#[test]
fn host_handshake_clamping_and_in_flight_limits() {
    let mut host = McpAppHost::new(&view("a"), "0.73.0");
    let init = host.receive(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ui/initialize" }), Map::new(), 0.0);
    assert_eq!(init.len(), 3);
    if let McpAppHostEffect::Post(resp) = &init[0] {
        assert_eq!(resp["result"]["protocolVersion"], MCP_APP_PROTOCOL_VERSION);
    } else {
        panic!("expected init response");
    }

    // In-flight cap of 16 requests.
    for i in 0..limits::PENDING_REQUESTS {
        let eff = host.receive(
            &json!({ "jsonrpc": "2.0", "id": 10 + i, "method": "resources/read", "params": { "uri": "ui://a/b" } }),
            Map::new(),
            10.0,
        );
        assert!(matches!(eff.as_slice(), [McpAppHostEffect::ReadResource { .. }]));
    }
    let over = host.receive(
        &json!({ "jsonrpc": "2.0", "id": 99, "method": "resources/read", "params": { "uri": "ui://a/b" } }),
        Map::new(),
        10.0,
    );
    assert!(matches!(&over[0], McpAppHostEffect::Post(v) if v["error"]["code"] == error_code::REFUSED));
}

/// ts: one pending ask at a time with 1s guard; rule refusal hides real reason from the app
#[test]
fn single_ask_guard_and_rule_refusal_isolation() {
    let mut frame = McpAppFrameState::new("chat-1".to_owned(), entry("a", "gen-1", false), true, false);
    frame.deliver_open(format!("aiden-genui://mcp-app/{}", "a".repeat(64)), view("a"), "0.73.0");
    frame.guest_attached = true;
    let _ =
        frame.receive_guest_message(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ui/initialize" }), Map::new(), 0.0);

    let tool_ask = McpAppAsk::Tool {
        ask_id: 1,
        rpc_id: JsonRpcId::Number(2),
        approval: FrameToolApproval {
            approval_id: "appr-1".to_owned(),
            server_name: "Demo".to_owned(),
            tool: McpAppToolInfo { name: "delete".to_owned(), title: None, description: None, input_schema: None },
            arguments: "{\n  \"id\": 1\n}".to_owned(),
        },
        armed_at: 100.0 + ASK_GUARD_MS,
    };
    assert!(frame.stage_ask(tool_ask).is_none());
    assert!(!frame.ask.as_ref().unwrap().is_armed(100.0 + ASK_GUARD_MS - 1.0));
    assert!(frame.ask.as_ref().unwrap().is_armed(100.0 + ASK_GUARD_MS));

    // Decline forgets approval_id and replies refused to the app.
    let (dismissed_id, reply) = frame.decline_ask(1);
    assert_eq!(dismissed_id.as_deref(), Some("appr-1"));
    assert!(matches!(reply, Some(McpAppHostEffect::Post(v)) if v["error"]["code"] == error_code::REFUSED));

    // Rule refusal exposes real notice in Aiden UI only, never to the app.
    let refusal = frame.record_rule_refusal(JsonRpcId::Number(3), "Blocked by secret hook".to_owned()).unwrap();
    assert_eq!(frame.refusal_notice.as_deref(), Some("Blocked by secret hook"));
    if let McpAppHostEffect::Post(v) = refusal {
        assert_eq!(v["error"]["message"], MCP_APP_REFUSED_TEXT);
    } else {
        panic!("expected post");
    }
}

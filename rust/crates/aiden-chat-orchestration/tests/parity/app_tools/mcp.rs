//! `main/services/mcp-manage-tool.test.ts`.

use std::sync::{Arc, Mutex};

use aiden_app_proposals::{ProposalKind, compute_proposal_digest};
use aiden_chat_orchestration::app_tools::mcp::{McpManagePort, aiden_manage_mcp_tool};
use aiden_json::{Value, json};
use aiden_mcp::presets::McpPresetHost;
use pretty_assertions::assert_eq;

use super::{Reply, answer, at, call, is_outside, refused, text};

struct Port {
    server: Mutex<Value>,
    disabled: Mutex<Vec<String>>,
}

impl McpManagePort for Port {
    fn list_servers(&self) -> Result<Vec<Value>, String> {
        Ok(vec![
            json!({ "id": "mcp-linear", "name": "Linear", "transport": "http", "enabled": true, "url": "https://mcp.linear.app/mcp", "hasStoredHeaders": true, "hasStoredEnv": false }),
            json!({
                "id": "mcp-local", "name": "Local", "transport": "stdio", "enabled": true,
                "url": "https://example.test/mcp?api_key=hunter2",
                "args": ["run", "--api-key", "hunter2", "--token=hunter2", "Authorization: Bearer hunter2", "--verbose"],
                "hasStoredHeaders": false, "hasStoredEnv": false,
            }),
        ])
    }
    fn server(&self, id: &str) -> Result<Option<Value>, String> {
        Ok((id == "mcp-linear").then(|| self.server.lock().unwrap().clone()))
    }
    fn test_server(&self, _id: &str) -> Result<Value, String> {
        Ok(json!({ "ok": true, "toolCount": 5 }))
    }
    fn disable_server(&self, id: &str) -> Result<Value, String> {
        self.disabled.lock().unwrap().push(id.to_owned());
        Ok(json!({ "disabled": true, "name": "Linear" }))
    }
    fn preset_host(&self) -> McpPresetHost {
        McpPresetHost { platform: "linux".to_owned(), homedir: "/home/person".to_owned() }
    }
}

fn port() -> Arc<Port> {
    Arc::new(Port {
        server: Mutex::new(json!({
            "id": "mcp-linear", "name": "Linear", "transport": "http", "url": "https://mcp.linear.app/mcp",
            "headers": { "Authorization": "aiden-secret:v1:existing-marker" }, "enabled": true,
        })),
        disabled: Mutex::default(),
    })
}

#[test]
fn listing_masks_credentials_and_turning_off_needs_no_card() {
    let (reply, port) = (Reply::new(), port());
    let tool = aiden_manage_mcp_tool(Arc::clone(&reply.turn), port.clone());
    let listed = answer(&tool, json!({ "action": "list" }));
    assert_eq!(
        at(&listed, "servers").as_array().unwrap()[1].get("args").unwrap(),
        &json!(["run", "--api-key", "[redacted]", "--token=[redacted]", "Authorization: [redacted]", "--verbose"])
    );
    assert!(!aiden_json::to_string(&listed).contains("hunter2"));

    call(&tool, json!({ "action": "disable", "serverId": "mcp-linear" })).unwrap();
    assert_eq!(*port.disabled.lock().unwrap(), ["mcp-linear"]);
    assert_eq!(reply.shown(), 0);

    // A server's own words taint the run.
    assert!(is_outside(&call(&tool, json!({ "action": "test", "serverId": "mcp-linear" })).unwrap()));
}

#[test]
fn credentials_and_dangerous_variables_never_reach_a_card() {
    let reply = Reply::new();
    let tool = aiden_manage_mcp_tool(Arc::clone(&reply.turn), port());
    refused(
        &tool,
        json!({ "action": "propose_add", "name": "Notion", "transport": "http", "url": "https://mcp.notion.com/mcp?token=sk-leak1234567890" }),
        "must not contain embedded credentials",
    );
    refused(
        &tool,
        json!({ "action": "propose_add", "name": "N", "url": "https://mcp.notion.com/mcp", "headers": { "X-Api-Key": "plain" } }),
        "secretHeaderNames",
    );
    for name in [
        "NODE_OPTIONS",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NODE_EXTRA_CA_CERTS",
        "NODE_TLS_REJECT_UNAUTHORIZED",
        "HOME",
        "XDG_CONFIG_HOME",
        "NPM_CONFIG_REGISTRY",
        "PIP_INDEX_URL",
        "UV_INDEX_URL",
        "CARGO_HOME",
        "ld_preload",
    ] {
        let base = |field: &str, value: Value| {
            let mut args = json!({ "action": "propose_add", "name": "Bad", "transport": "stdio", "command": "npx" });
            args.as_object_mut().unwrap().insert(field, value);
            args
        };
        let mut plain = json!({});
        plain.as_object_mut().unwrap().insert(name, "x".into());
        refused(&tool, base("env", plain), "blocked for security reasons");
        refused(&tool, base("secretEnvNames", json!([name])), "blocked for security reasons");
    }
    assert_eq!(reply.shown(), 0);
}

#[test]
fn a_new_server_defaults_to_this_workspace_and_asks_for_its_secret_on_the_card() {
    let reply = Reply::new();
    let tool = aiden_manage_mcp_tool(Arc::clone(&reply.turn), port());
    let out = answer(
        &tool,
        json!({ "action": "propose_add", "name": "Notion", "transport": "http", "url": "https://mcp.notion.com/mcp", "secretHeaderNames": ["Authorization"] }),
    );
    let card = reply.card(&out);
    assert_eq!(card.scope_options.len(), 2);
    assert_eq!(card.default_scope_id.as_deref(), Some("workspace"));
    assert_eq!(card.secret_fields.iter().map(|f| f.label.as_str()).collect::<Vec<_>>(), ["Authorization"]);
    assert_eq!(card.remote_supported, Some(false));
    assert_eq!(text(&reply.payload(&out), "workspaceOnlyId"), "ws-1");
    assert_ne!(card.scope_options[0].digest, card.scope_options[1].digest);
}

#[test]
fn an_edit_that_moves_the_server_leaves_its_secrets_behind() {
    let (reply, port) = (Reply::new(), port());
    let tool = aiden_manage_mcp_tool(Arc::clone(&reply.turn), port.clone());
    let edit = |fields: Value| {
        let mut args = json!({ "action": "propose_edit", "serverId": "mcp-linear" });
        for (name, value) in fields.as_object().unwrap() {
            args.as_object_mut().unwrap().insert(name.as_str(), value.clone());
        }
        answer(&tool, args)
    };
    // Another address, or another environment, strips the stored headers and says so.
    for moved in [json!({ "url": "https://new-host.example/mcp" }), json!({ "env": { "CUSTOM_MODE": "debug" } })] {
        let out = edit(moved);
        let payload = reply.payload(&out);
        assert_eq!(payload.get("sameDestinationEdit"), None);
        assert_eq!(at(&payload, "server").get("headers"), None);
        assert!(!reply.card(&out).warnings.is_empty());
    }
    // Renaming one that is off keeps it off, keeps its secrets, and pins the record it came from.
    port.server.lock().unwrap().as_object_mut().unwrap().insert("enabled", false.into());
    let payload = reply.payload(&edit(json!({ "name": "Linear work" })));
    let saved = port.server.lock().unwrap().clone();
    assert_eq!(at(&payload, "server").get("enabled"), Some(&Value::Bool(false)));
    assert_eq!(at(&payload, "server").get("headers"), saved.get("headers"));
    assert_eq!(payload.get("sameDestinationEdit"), Some(&Value::Bool(true)));
    assert_eq!(text(&payload, "editOfDigest"), compute_proposal_digest(ProposalKind::McpSave, &saved));
}

#[test]
fn turning_a_server_on_pins_everything_it_would_run_with() {
    let (reply, port) = (Reply::new(), port());
    let tool = aiden_manage_mcp_tool(Arc::clone(&reply.turn), port.clone());
    let out = answer(&tool, json!({ "action": "propose_enable", "serverId": "mcp-linear" }));
    let (payload, saved) = (reply.payload(&out), port.server.lock().unwrap().clone());
    assert_eq!(reply.card(&out).remote_supported, Some(false));
    assert_eq!(text(&payload, "expectedEnvDigest"), compute_proposal_digest(ProposalKind::McpEnable, &json!({})));
    assert_eq!(
        text(&payload, "expectedHeadersDigest"),
        compute_proposal_digest(ProposalKind::McpEnable, saved.get("headers").unwrap())
    );
}

/// Main's card says it approves the launch and connects; approving it does neither (service-main.ts
/// saves with `approveLaunch: false`).
#[test]
fn a_card_for_a_local_server_says_its_command_is_approved_in_settings() {
    let (reply, port) = (Reply::new(), port());
    let tool = aiden_manage_mcp_tool(Arc::clone(&reply.turn), port.clone());
    let add = json!({ "action": "propose_add", "name": "Docs", "transport": "stdio", "command": "docs-mcp" });
    let added = reply.card(&answer(&tool, add));
    *port.server.lock().unwrap() =
        json!({ "id": "mcp-linear", "name": "Linear", "transport": "stdio", "command": "linear", "enabled": false });
    let enabled = reply.card(&answer(&tool, json!({ "action": "propose_enable", "serverId": "mcp-linear" })));
    for (card, button) in [(added, "Save"), (enabled, "Enable")] {
        assert!(card.summary.ends_with("It starts only once its command is approved in Settings."), "{}", card.summary);
        assert_eq!(card.approve_label.as_deref(), Some(button));
    }
}

#[test]
fn a_reply_holds_eight_cards() {
    let reply = Reply::new();
    let tool = aiden_manage_mcp_tool(Arc::clone(&reply.turn), port());
    let remove = || json!({ "action": "propose_remove", "serverId": "mcp-linear" });
    for _ in 0..8 {
        answer(&tool, remove());
    }
    refused(&tool, remove(), "already has eight proposal cards");
    assert_eq!(reply.service.list("chat-1").unwrap().len(), 8);
}

//! Rust-only: a helper's connector tools through the app. No TS test drives them this way. A helper
//! that was granted both a read-only and a mutating tool of one connector gets both, and each exact
//! call waits for its own "Allow once" card (`subagent-mcp-read-core.ts`, `mcp-mutation-broker`).
//! The connector is a loopback service.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};
use aiden_mcp::server::{McpServer, McpTransport};

use crate::mcp_provider_auth::fake_provider_mcp::FakeProviderMcpServer;

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

/// The names of the tools the helper's model was offered.
fn offered_tools(app: &AppHarness, marker: &str) -> Vec<String> {
    app.provider
        .requests()
        .into_iter()
        .filter(|request| {
            let messages = request.body.get("messages").and_then(Value::as_array);
            messages.into_iter().flatten().any(|message| {
                message.get("role").and_then(Value::as_str) == Some("user")
                    && aiden_json::to_string(message).contains(marker)
            })
        })
        .flat_map(|request| {
            let tools = request.body.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
            tools.into_iter().filter_map(|tool| {
                let function = tool.get("function").unwrap_or(&tool);
                function.get("name").and_then(Value::as_str).map(str::to_owned)
            })
        })
        .collect()
}

/// rust-only: the granted read tool used to be lost when the same helper also got a mutating one
#[test]
fn a_helper_granted_read_and_mutating_connector_tools_can_call_both_after_each_is_allowed() {
    let schema = aiden_json::json!({"type": "object", "properties": {}});
    let fake = FakeProviderMcpServer::start_serving(
        aiden_json::json!([
            {"name": "read_note", "inputSchema": schema, "annotations": {"readOnlyHint": true}},
            {"name": "write_note", "inputSchema": schema, "annotations": {"readOnlyHint": false}},
        ]),
        true,
    );
    let server = McpServer {
        id: "notes".to_owned(),
        name: "Notes".to_owned(),
        transport: McpTransport::Http,
        url: Some(fake.service_url.clone()),
        enabled: true,
        ..McpServer::default()
    };
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("mcpServers", Value::Array(vec![server.to_value()]));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save mcpServers");

    let marker = "E2E connector helper child";
    let call = |name: &str| ScriptedCall { name: name.to_owned(), arguments: Object::new() };
    let child = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: marker.to_owned(),
            calls: vec![call("mcp__notes__read_note"), call("mcp__notes__write_note")],
            final_text: "Used both.".to_owned(),
        })
        .expect("enqueue child");
    let prompt = "Update the notes with a helper.";
    let capabilities = aiden_json::json!({
        "workspaceRead": false,
        "workspaceWrite": false,
        "web": false,
        "mcp": [{ "serverId": "notes", "tools": ["read_note"] }],
        "mcpMutations": [{ "serverId": "notes", "tools": ["write_note"] }],
    });
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "capabilities": capabilities,
                    "tasks": [{ "role": "scout", "label": "Update notes", "task": marker }]
                })),
            }],
            final_text: "The helper finished.".to_owned(),
        })
        .expect("enqueue parent");
    app.send_with_button(prompt);

    app.wait_until("the read card", |a| {
        a.has_text_containing("read-only MCP tool notes:read_note") && a.button("Allow once").is_some()
    });
    assert!(fake.called_tools().is_empty(), "nothing is called before it is allowed");
    app.click_button("Allow once");
    app.wait_until("the change card", |a| {
        a.has_text_containing("Mutate through notes:write_note") && a.button("Allow once").is_some()
    });
    assert_eq!(fake.called_tools(), vec!["read_note"]);
    app.click_button("Allow once");
    app.wait_until("parent turn settles", |a| a.has_text_containing("The helper finished."));

    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    assert_eq!(fake.called_tools(), vec!["read_note", "write_note"]);
    let offered = offered_tools(&app, marker);
    for tool in ["mcp__notes__read_note", "mcp__notes__write_note"] {
        assert!(offered.iter().any(|name| name == tool), "{tool} is offered: {offered:?}");
    }
}

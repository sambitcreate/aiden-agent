//! Rust-only: a helper's connector tools through the app. No TS test drives them this way. A helper
//! that was granted both a read-only and a mutating tool of one connector gets both, and each exact
//! call waits for its own "Allow once" card (`subagent-mcp-read-core.ts`, `mcp-mutation-broker`).
//! The connector is a loopback service.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario, ToolScenarioHandle};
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

/// Sends `prompt`, whose turn starts one helper on task `marker`, granted both tools, that calls
/// `tools` in order.
fn run_helper(app: &mut AppHarness, prompt: &str, marker: &str, tools: &[&str]) -> ToolScenarioHandle {
    let child = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: marker.to_owned(),
            calls: tools
                .iter()
                .map(|tool| ScriptedCall { name: format!("mcp__notes__{tool}"), arguments: Object::new() })
                .collect(),
            final_text: "Helper done.".to_owned(),
        })
        .expect("enqueue child");
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "capabilities": {
                        "workspaceRead": false,
                        "workspaceWrite": false,
                        "web": false,
                        "mcp": [{ "serverId": "notes", "tools": ["read_note"] }],
                        "mcpMutations": [{ "serverId": "notes", "tools": ["write_note"] }],
                    },
                    "tasks": [{ "role": "scout", "label": "Notes", "task": marker }]
                })),
            }],
            final_text: format!("Done: {prompt}"),
        })
        .expect("enqueue parent");
    app.send_with_button(prompt);
    child
}

/// rust-only: the granted read tool used to be lost when the same helper also got a mutating one
#[test]
fn a_helper_granted_read_and_mutating_connector_tools_can_call_either_after_it_is_allowed() {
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

    // One helper reads, then tries to write: a foreground helper gets one outbound call
    // (`maxNetworkOperations: 1`, main/services/subagents/subagent-foreground-persistence-v2.ts:405).
    let reader = "E2E connector helper reader";
    let read_child = run_helper(&mut app, "Read the notes with a helper.", reader, &["read_note", "write_note"]);
    app.wait_until("the read card", |a| {
        a.has_text_containing("read-only MCP tool notes:read_note") && a.button("Allow once").is_some()
    });
    assert!(fake.called_tools().is_empty(), "nothing is called before it is allowed");
    app.click_button("Allow once");
    // The change asks too, and is refused as it would go out: only a sent call spends the budget
    // (subagent-mcp-mutation.ts:767-779 `consumeNetworkOperation` in `beforeRawBytes`).
    app.wait_until("the reader's change card", |a| a.has_text_containing("Notes wants to call notes:write_note"));
    app.click_button("Allow once");
    app.wait_until("the reader's turn settles", |a| a.has_text_containing("Done: Read the notes with a helper."));
    assert!(read_child.state().error.is_none(), "{:?}", read_child.state().error);
    assert_eq!(fake.called_tools(), vec!["read_note"], "the second outbound call is refused");

    let writer = "E2E connector helper writer";
    let write_child = run_helper(&mut app, "Update the notes with a helper.", writer, &["write_note"]);
    // The card's own question (chat-approval-card.tsx:630, subagent-mcp-mutation-approval.tsx).
    app.wait_until("the change card", |a| {
        a.has_text_containing("Notes wants to call notes:write_note") && a.button("Allow once").is_some()
    });
    assert_eq!(fake.called_tools(), vec!["read_note"]);
    app.click_button("Allow once");
    app.wait_until("the writer's turn settles", |a| a.has_text_containing("Done: Update the notes with a helper."));
    assert!(write_child.state().error.is_none(), "{:?}", write_child.state().error);
    assert_eq!(fake.called_tools(), vec!["read_note", "write_note"]);

    for marker in [reader, writer] {
        let offered = offered_tools(&app, marker);
        for tool in ["mcp__notes__read_note", "mcp__notes__write_note"] {
            assert!(offered.iter().any(|name| name == tool), "{tool} is offered to {marker}: {offered:?}");
        }
    }
}

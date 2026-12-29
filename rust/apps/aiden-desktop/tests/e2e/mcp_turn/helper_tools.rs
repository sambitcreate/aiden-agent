//! Rust-only: a helper's connector tools through the app. No TS test drives them this way. A helper
//! that was granted both a read-only and a mutating tool of one connector gets both, and each exact
//! call waits for its own "Allow once" card (`subagent-mcp-read-core.ts`, `mcp-mutation-broker`).
//! The connector is a loopback service.

use std::collections::BTreeMap;

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_json::{Object, Value};
use aiden_mcp::identity::{McpToolNamingServer, mcp_scoped_agent_tool_name};
use aiden_mcp::server::{McpServer, McpTransport};

use crate::mcp_provider_auth::fake_provider_mcp::FakeProviderMcpServer;

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

/// The tools the helper's model was offered, by name: what each says and takes.
fn offered_tools(app: &AppHarness, marker: &str) -> BTreeMap<String, Value> {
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
                Some((function.get("name").and_then(Value::as_str)?.to_owned(), function.clone()))
            })
        })
        .collect()
}

/// Sends `prompt`, whose turn starts one helper on task `marker`, granted the connector tools `read`
/// and `change`, that makes `calls` in order.
fn run_helper(
    app: &mut AppHarness,
    prompt: &str,
    marker: &str,
    (read, change): (&str, &str),
    calls: Vec<(&str, Value)>,
) -> ToolScenarioHandle {
    let calls =
        calls.into_iter().map(|(name, arguments)| ScriptedCall { name: name.to_owned(), arguments: object(arguments) });
    let child = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: marker.to_owned(),
            calls: calls.collect(),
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
                        "mcp": [{ "serverId": "notes", "tools": [read] }],
                        "mcpMutations": [{ "serverId": "notes", "tools": [change] }],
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

/// An Ask workspace with one connector, "notes", that offers `tools`.
fn launch_with_notes(tools: Value) -> (AppHarness, std::sync::Arc<FakeProviderMcpServer>) {
    let fake = FakeProviderMcpServer::start_serving(tools, true);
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
    (app, fake)
}

/// rust-only: the granted read tool used to be lost when the same helper also got a mutating one
#[test]
fn a_helper_granted_read_and_mutating_connector_tools_can_call_either_after_it_is_allowed() {
    let schema = aiden_json::json!({"type": "object", "properties": {}});
    let (mut app, fake) = launch_with_notes(aiden_json::json!([
        {"name": "read_note", "inputSchema": schema, "annotations": {"readOnlyHint": true}},
        {"name": "write_note", "inputSchema": schema, "annotations": {"readOnlyHint": false}},
    ]));
    let granted = ("read_note", "write_note");
    let call = |tool: &'static str| (tool, aiden_json::json!({}));

    // One helper reads, then tries to write: a foreground helper gets one outbound call
    // (`maxNetworkOperations: 1`, main/services/subagents/subagent-foreground-persistence-v2.ts:405).
    let reader = "E2E connector helper reader";
    let read_child = run_helper(
        &mut app,
        "Read the notes with a helper.",
        reader,
        granted,
        vec![call("notes__read_note"), call("notes__write_note")],
    );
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
    let write_child =
        run_helper(&mut app, "Update the notes with a helper.", writer, granted, vec![call("notes__write_note")]);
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
        for tool in ["notes__read_note", "notes__write_note"] {
            assert!(offered.contains_key(tool), "{tool} is offered to {marker}: {:?}", offered.keys());
        }
    }
}

/// `subagent-mcp-read.ts:1236-1243`, `subagent-mcp-mutation.ts:985-996`: the helper's model is told
/// what each connector tool takes, under a name every provider accepts.
#[test]
fn a_helpers_connector_tools_say_what_they_take_under_names_a_provider_accepts() {
    let (read, change) = ("issues.search", "create_an_issue_in_the_project_that_the_person_has_open_right_now");
    let search = aiden_json::json!({
        "type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]
    });
    let create = aiden_json::json!({
        "type": "object",
        "properties": {"title": {"type": "string"}, "labels": {"type": "array", "items": {"type": "string"}}},
        "required": ["title"]
    });
    let (mut app, fake) = launch_with_notes(aiden_json::json!([
        {"name": read, "inputSchema": search, "annotations": {"readOnlyHint": true}},
        {"name": change, "inputSchema": create, "annotations": {"readOnlyHint": false}},
    ]));
    let notes = McpToolNamingServer { id: "notes".to_owned(), name: "notes".to_owned() };
    let name = |tool| mcp_scoped_agent_tool_name(&notes, tool, std::slice::from_ref(&notes));
    let (search_name, create_name) = (name(read), name(change));

    let marker = "E2E connector helper that searches";
    let calls = vec![(search_name.as_str(), aiden_json::json!({ "query": "door" }))];
    let child = run_helper(&mut app, "Search the issues with a helper.", marker, (read, change), calls);
    app.wait_until("the search card", |a| {
        a.has_text_containing("read-only MCP tool notes:issues.search") && a.button("Allow once").is_some()
    });
    let offered = offered_tools(&app, marker);
    for (name, schema) in [(&search_name, &search), (&create_name, &create)] {
        assert!(name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)), "{name}");
        let tool = offered.get(name).unwrap_or_else(|| panic!("{name} is offered: {:?}", offered.keys()));
        assert_eq!(tool.get("parameters"), Some(schema), "{name}");
    }
    let said = |name: &str| offered[name].get("description").and_then(Value::as_str).unwrap_or_default().to_owned();
    assert!(said(&search_name).starts_with("Read untrusted external data through one exact user-approved"));
    assert!(said(&create_name).starts_with("Mutate data through one exact configured remote MCP tool"));
    app.click_button("Allow once");
    app.wait_until("the turn settles", |a| a.has_text_containing("Done: Search the issues with a helper."));
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    assert_eq!(fake.called_tools(), vec![read]);
}

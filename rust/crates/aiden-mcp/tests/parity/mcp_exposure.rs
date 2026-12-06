//! port-of: main/services/mcp-exposure.test.ts

use aiden_json::{Value, json};
use aiden_mcp::assistant::assistant_mcp_server_inventory;
use aiden_mcp::exposure::{McpExposure, mark_mcp_tool_exposure, partition_mcp_tools, plan_mcp_server_exposure};
use aiden_mcp::identity::{McpAgentTool, ToolDiscoveryMetadata, mcp_agent_tool_names, mcp_server_tool_prefix};
use aiden_mcp::server::{McpServer, McpTransport, is_mcp_server, parse_mcp_server};

fn remote(id: &str, patch: impl FnOnce(&mut McpServer)) -> McpServer {
    let mut server = McpServer {
        id: id.to_owned(),
        name: format!("{}{}", id[..1].to_uppercase(), &id[1..]),
        transport: McpTransport::Http,
        url: Some(format!("https://{id}.example.test/mcp")),
        enabled: true,
        ..McpServer::default()
    };
    patch(&mut server);
    server
}

fn server_value(server: &McpServer) -> Value {
    server.to_value()
}

/// Build a server's MCP tools the way the desktop manager does.
fn build_server_tools(server: &McpServer, inventory: &[String], configured: &[McpServer]) -> Vec<McpAgentTool> {
    let Some(plan) = plan_mcp_server_exposure(Some(server.exposure), &server.hidden_tools, inventory) else {
        return Vec::new();
    };
    let naming = configured
        .iter()
        .map(|entry| aiden_mcp::identity::McpToolNamingServer::new(entry.id.clone(), entry.name.clone()))
        .collect::<Vec<_>>();
    let self_naming = aiden_mcp::identity::McpToolNamingServer::new(server.id.clone(), server.name.clone());
    let names = mcp_agent_tool_names(&self_naming, &naming, inventory);
    let discovery = ToolDiscoveryMetadata {
        namespace: format!("mcp:{:<24}", server.id).chars().take(28).collect::<String>().replace(' ', "0"),
        label: server.name.clone(),
        alias: Some(mcp_server_tool_prefix(&self_naming, &naming)),
        description: Some(format!("{} service", server.name)),
        instructions: None,
    };
    plan.tools
        .iter()
        .map(|name| {
            let tool = McpAgentTool {
                name: names.get(name).cloned().unwrap_or_default(),
                label: Some(format!("{}/{name}", server.name)),
                description: format!("{name} in {}", server.name),
                identity: Some(aiden_mcp::identity::McpAgentToolIdentity {
                    server_id: server.id.clone(),
                    tool_name: name.clone(),
                }),
                ..McpAgentTool::default()
            };
            mark_mcp_tool_exposure(tool, discovery.clone(), &plan)
        })
        .collect()
}

/// ts: exposure and hidden tools survive parsing; defaults are stored as absent fields
#[test]
fn exposure_and_hidden_tools_survive_parsing_defaults_are_stored_as_absent_fields() {
    let direct = remote("docs", |server| {
        server.exposure = McpExposure::Direct;
        server.hidden_tools = vec!["delete_page".to_owned(), "search".to_owned()];
    });
    let parsed = parse_mcp_server(&server_value(&direct)).unwrap();
    assert_eq!(parsed.exposure, McpExposure::Direct);
    assert_eq!(parsed.hidden_tools, ["delete_page", "search"]);
    // A save that returns to the defaults clears the stored fields.
    let reset = parse_mcp_server(&server_value(&remote("docs", |_| {}))).unwrap();
    assert_eq!(server_value(&reset), server_value(&remote("docs", |_| {})));
    assert_eq!(reset.exposure, McpExposure::Auto);
    assert!(reset.hidden_tools.is_empty());
    let mut value = server_value(&remote("docs", |_| {}));
    value.as_object_mut().unwrap().insert("exposure".to_owned(), Value::from("hidden"));
    value.as_object_mut().unwrap().insert("hiddenTools".to_owned(), json!(["search"]));
    assert!(is_mcp_server(&value));
}

/// ts: malformed exposure settings are rejected by save and by hand-edited config
#[test]
fn malformed_exposure_settings_are_rejected_by_save_and_by_hand_edited_config() {
    let mut bad: Vec<(&str, Value)> = Vec::new();
    for (label, value) in [
        ("exposure-sometimes", json!("sometimes")),
        ("exposure-number", json!(1)),
        ("hidden-tools-string", json!("search")),
        ("hidden-tools-empty-name", json!([""])),
        ("hidden-tools-number", json!([42])),
        ("hidden-tools-newline", json!(["a\nb"])),
        ("hidden-tools-too-long", json!(["x".repeat(257)])),
        ("hidden-tools-duplicate", json!(["search", "search"])),
        ("hidden-tools-too-many", json!((0..513).map(|index| format!("tool_{index}")).collect::<Vec<_>>())),
    ] {
        bad.push((label, value));
    }
    for (label, patch) in bad {
        let mut value = server_value(&remote("docs", |_| {}));
        let object = value.as_object_mut().unwrap();
        if label.starts_with("exposure") {
            object.insert("exposure".to_owned(), patch.clone());
        } else {
            object.insert("hiddenTools".to_owned(), patch.clone());
        }
        let error = parse_mcp_server(&value).unwrap_err();
        assert!(error.contains("MCP exposure") || error.contains("Hidden MCP tools"), "{label}: {error}");
        assert!(!is_mcp_server(&value), "{label}");
    }
}

/// ts: turns without codemode declare every offered tool directly and still omit hidden ones
#[test]
fn turns_without_codemode_declare_every_offered_tool_directly_and_still_omit_hidden_ones() {
    let exposure_servers = vec![
        remote("auto", |_| {}),
        remote("direct", |server| server.exposure = McpExposure::Direct),
        remote("hidden", |server| server.exposure = McpExposure::Hidden),
        remote("partial", |server| server.hidden_tools = vec!["delete_page".to_owned()]),
        remote("allhidden", |server| {
            server.hidden_tools = vec!["search".to_owned(), "create_page".to_owned(), "delete_page".to_owned()]
        }),
        remote("files", |server| {
            server.hidden_tools = vec!["search".to_owned(), "create_page".to_owned(), "delete_page".to_owned()]
        }),
    ];
    let inventory = ["search".to_owned(), "create_page".to_owned(), "delete_page".to_owned()];
    let mut tools: Vec<McpAgentTool> = vec![McpAgentTool::host("read_file")];
    for server in &exposure_servers {
        tools.extend(build_server_tools(server, &inventory, &exposure_servers));
    }
    let (declared, deferred) = partition_mcp_tools(&tools, false);
    assert!(deferred.is_empty());
    let mut names: Vec<String> = declared
        .iter()
        .map(|tool| match &tool.identity {
            Some(identity) => format!("{}/{}", identity.server_id, identity.tool_name),
            None => tool.name.clone(),
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "auto/create_page",
            "auto/delete_page",
            "auto/search",
            "direct/create_page",
            "direct/delete_page",
            "direct/search",
            "partial/create_page",
            "partial/search",
            "read_file",
        ]
    );
}

/// ts: hiding a tool never renames the server's other tools
#[test]
fn hiding_a_tool_never_renames_the_servers_other_tools() {
    let server = remote("docs", |_| {});
    let names = |patch: &dyn Fn(&mut McpServer)| {
        let patched = remote("docs", |entry| patch(entry));
        build_server_tools(&patched, &["search".to_owned(), "Search".to_owned()], std::slice::from_ref(&server))
            .into_iter()
            .map(|tool| tool.name)
            .collect::<Vec<_>>()
    };
    let without_hiding = names(&|_| {});
    let shown_second = without_hiding[1].clone();
    assert_eq!(names(&|entry| entry.hidden_tools = vec!["search".to_owned()]), [shown_second]);
}

/// ts: the Assistant's automation inventory leaves out servers switched off for the model
#[test]
fn the_assistants_automation_inventory_leaves_out_servers_switched_off_for_the_model() {
    let inventory = assistant_mcp_server_inventory(&[
        remote("docs", |_| {}),
        remote("secret", |server| server.exposure = McpExposure::Hidden),
        remote("partial", |server| server.hidden_tools = vec!["search".to_owned()]),
    ]);
    let ids: Vec<&str> = inventory.servers.iter().map(|server| server.id.as_str()).collect();
    assert_eq!(ids, ["docs", "partial"]);
    assert_eq!(inventory.total_enabled_servers, 2);
}

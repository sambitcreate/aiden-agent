//! port-of: main/services/mcp-exposure.test.ts

use std::collections::HashSet;
use std::sync::Arc;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolDiscoveryMetadata, ToolFailure, ToolUpdates};
use aiden_agent_runtime::codemode::{is_pi_codemode_callable, partition_pi_codemode_tools};
use aiden_agent_runtime::tool_discovery::{PiToolDiscoveryHost, create_pi_tool_discovery};
use aiden_chat_orchestration::prompt::{DiscoverableTool, McpServersSectionOptions, render_mcp_servers_section};
use aiden_json::{Object, Value, json};
use aiden_mcp::exposure::{McpExposure, plan_mcp_server_exposure};
use aiden_mcp::identity::{McpToolNamingServer, mcp_agent_tool_names, mcp_server_tool_prefix};
use aiden_mcp::server::{McpServer, McpTransport};
use async_trait::async_trait;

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

struct StubTool {
    name: String,
    label: String,
    description: String,
    parameters: Value,
    codemode: Option<bool>,
    always_declared: bool,
    discovery: Option<ToolDiscoveryMetadata>,
    mcp_identity: Option<(String, String)>,
}

#[async_trait]
impl AgentTool for StubTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn codemode(&self) -> Option<bool> {
        self.codemode
    }
    fn always_declared(&self) -> bool {
        self.always_declared
    }
    fn discovery(&self) -> Option<ToolDiscoveryMetadata> {
        self.discovery.clone()
    }
    fn mcp_identity(&self) -> Option<(String, String)> {
        self.mcp_identity.clone()
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Err(ToolFailure("never executed".to_owned()))
    }
}

fn build_server_tools(
    server: &McpServer,
    inventory: &[String],
    configured: &[McpServer],
    resources: bool,
) -> Vec<Arc<dyn AgentTool>> {
    let Some(plan) = plan_mcp_server_exposure(Some(server.exposure), &server.hidden_tools, inventory) else {
        return Vec::new();
    };
    let naming: Vec<McpToolNamingServer> =
        configured.iter().map(|s| McpToolNamingServer::new(s.id.clone(), s.name.clone())).collect();
    let self_naming = McpToolNamingServer::new(server.id.clone(), server.name.clone());
    let names = mcp_agent_tool_names(&self_naming, &naming, inventory);
    let prefix = mcp_server_tool_prefix(&self_naming, &naming);
    let discovery = ToolDiscoveryMetadata {
        namespace: format!("mcp:{:<24}", server.id).chars().take(28).collect::<String>().replace(' ', "0"),
        label: server.name.clone(),
        alias: Some(prefix.clone()),
        description: Some(format!("{} service", server.name)),
        instructions: None,
    };
    let mut tools: Vec<Arc<dyn AgentTool>> = plan
        .tools
        .iter()
        .map(|raw_name| {
            Arc::new(StubTool {
                name: names.get(raw_name).cloned().unwrap_or_default(),
                label: format!("{}/{raw_name}", server.name),
                description: format!("{raw_name} in {}", server.name),
                parameters: json!({ "type": "object", "properties": {} }),
                codemode: Some(true),
                always_declared: plan.always_declared,
                discovery: Some(discovery.clone()),
                mcp_identity: Some((server.id.clone(), raw_name.clone())),
            }) as Arc<dyn AgentTool>
        })
        .collect();
    if resources {
        tools.push(Arc::new(StubTool {
            name: format!("{prefix}__resources"),
            label: "resources".to_owned(),
            description: "Read resources".to_owned(),
            parameters: json!({ "type": "object", "properties": {} }),
            codemode: Some(true),
            always_declared: plan.always_declared,
            discovery: Some(discovery),
            mcp_identity: None,
        }));
    }
    tools
}

fn host_tool(name: &str) -> Arc<dyn AgentTool> {
    Arc::new(StubTool {
        name: name.to_owned(),
        label: name.to_owned(),
        description: name.to_owned(),
        parameters: json!({ "type": "object", "properties": {} }),
        codemode: None,
        always_declared: false,
        discovery: None,
        mcp_identity: None,
    })
}

fn exposure_servers() -> Vec<McpServer> {
    vec![
        remote("auto", |_| {}),
        remote("direct", |s| s.exposure = McpExposure::Direct),
        remote("hidden", |s| s.exposure = McpExposure::Hidden),
        remote("partial", |s| s.hidden_tools = vec!["delete_page".to_owned()]),
        remote("allhidden", |s| {
            s.hidden_tools = vec!["search".to_owned(), "create_page".to_owned(), "delete_page".to_owned()];
        }),
        remote("files", |s| {
            s.hidden_tools = vec!["search".to_owned(), "create_page".to_owned(), "delete_page".to_owned()];
        }),
    ]
}

struct Assembled {
    all: Vec<Arc<dyn AgentTool>>,
    declared: Vec<String>,
    deferred: Vec<String>,
    section: String,
}

fn raw_name(tool: &dyn AgentTool) -> String {
    match tool.mcp_identity() {
        Some((server_id, tool_name)) => format!("{server_id}/{tool_name}"),
        None => tool.name().to_owned(),
    }
}

fn assemble(servers: &[McpServer], codemode: bool) -> Assembled {
    let inventory = vec!["search".to_owned(), "create_page".to_owned(), "delete_page".to_owned()];
    let mut all: Vec<Arc<dyn AgentTool>> = Vec::new();
    all.push(host_tool("read_file"));
    if codemode {
        all.push(host_tool("codemode"));
        all.push(host_tool("tool_search"));
    }
    for server in servers {
        all.extend(build_server_tools(server, &inventory, servers, server.id == "files"));
    }
    let (declared_tools, deferred_tools) = partition_pi_codemode_tools(&all);
    let mut declared_names: Vec<String> = declared_tools.iter().map(|t| raw_name(t.as_ref())).collect();
    declared_names.sort();
    let mut deferred_names: Vec<String> = deferred_tools.iter().map(|t| raw_name(t.as_ref())).collect();
    deferred_names.sort();

    let declared_set: HashSet<String> = declared_tools.iter().map(|t| t.name().to_owned()).collect();
    let discoverable: Vec<DiscoverableTool> = all
        .iter()
        .filter_map(|t| {
            let d = t.discovery()?;
            Some(DiscoverableTool::mcp(t.name(), &d.namespace, &d.label, d.alias, d.description))
        })
        .collect();
    let section = render_mcp_servers_section(
        &discoverable,
        &McpServersSectionOptions { declared: declared_set, connecting: false },
    );
    Assembled { all, declared: declared_names, deferred: deferred_names, section }
}

/// ts: codemode turns defer auto servers, declare direct servers, and never build hidden servers or tools
#[test]
fn codemode_turns_defer_auto_servers_declare_direct_servers_and_never_build_hidden_servers_or_tools() {
    let assembled = assemble(&exposure_servers(), true);
    assert_eq!(
        assembled.declared,
        vec!["codemode", "direct/create_page", "direct/delete_page", "direct/search", "read_file", "tool_search"]
    );
    assert_eq!(
        assembled.deferred,
        vec!["auto/create_page", "auto/delete_page", "auto/search", "partial/create_page", "partial/search"]
    );
    assert!(!assembled.all.iter().any(|t| t.name().starts_with("files__")));
    assert!(
        assembled
            .all
            .iter()
            .filter(|t| t.mcp_identity().is_some_and(|(sid, _)| sid == "direct"))
            .all(|t| is_pi_codemode_callable(t.as_ref()))
    );
}

/// ts: the mcp_servers section lists each offered server with its real reach and omits hidden ones
#[test]
fn mcp_servers_section_lists_each_offered_server_with_real_reach_and_omits_hidden_ones() {
    let servers = exposure_servers();
    let assembled = assemble(&servers, true);
    let line = |section: &'static str, _handle: &str| section;
    let _ = line;
    fn find_line<'a>(section: &'a str, handle: &str) -> Option<&'a str> {
        let prefix = format!("- {handle}:");
        section.lines().find(|l| l.starts_with(&prefix))
    }
    assert!(find_line(&assembled.section, "auto").unwrap().contains("(via codemode or tool_search)"));
    assert!(find_line(&assembled.section, "direct").unwrap().contains("(direct tools)"));
    assert!(find_line(&assembled.section, "partial").unwrap().contains("(via codemode or tool_search)"));
    for handle in ["hidden", "allhidden", "files"] {
        assert!(find_line(&assembled.section, handle).is_none(), "{handle}");
    }
    let direct_only = assemble(&servers, false);
    assert!(find_line(&direct_only.section, "auto").unwrap().contains("(direct tools)"));
}

struct VecDiscoveryHost {
    tools: Vec<Arc<dyn AgentTool>>,
}

impl PiToolDiscoveryHost for VecDiscoveryHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.tools.clone()
    }
    fn is_callable(&self, tool: &dyn AgentTool) -> bool {
        is_pi_codemode_callable(tool)
    }
}

/// ts: tool search and describeNamespace never see hidden servers or tools
#[test]
fn tool_search_and_describe_namespace_never_see_hidden_servers_or_tools() {
    let assembled = assemble(&exposure_servers(), true);
    let discovery = create_pi_tool_discovery(Arc::new(VecDiscoveryHost { tools: assembled.all.clone() }));
    let res = discovery.search_tools(&Value::from("page"), &json!({ "limit": 20 })).unwrap();
    let mut found: Vec<String> = res
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let name = entry.get("name").unwrap().as_str().unwrap();
            let tool = assembled.all.iter().find(|t| t.name() == name).unwrap();
            raw_name(tool.as_ref())
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        vec!["auto/create_page", "auto/delete_page", "direct/create_page", "direct/delete_page", "partial/create_page"]
    );
    for hidden in ["hidden", "allhidden", "files"] {
        let err = discovery.describe_namespace(&Value::from(hidden)).unwrap_err();
        assert!(err.contains("Unknown or unavailable namespace"), "{hidden}: {err}");
    }
    let partial = discovery.describe_namespace(&Value::from("partial")).unwrap();
    let mut partial_names: Vec<String> = partial
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.get("name").unwrap().as_str().unwrap().to_owned())
        .collect();
    partial_names.sort();
    assert_eq!(partial_names, vec!["partial__create_page", "partial__search"]);
}

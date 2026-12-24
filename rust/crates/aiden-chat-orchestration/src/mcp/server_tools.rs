//! The tools one server's listing becomes (the building half of `agentContextFor` in
//! `main/services/mcp.ts`), for a turn and for a background refresh alike: named against the whole
//! configuration, marked with the server's exposure, and memoized while the listing holds.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_agent_core::AgentTool;
use aiden_json::{Object, Value};
use aiden_mcp::config_lease::McpConfigurationLease;
use aiden_mcp::discovery::Dependency;
use aiden_mcp::exposure::{mark_mcp_tool_exposure, mcp_tool_visible_to_model, plan_mcp_server_exposure};
use aiden_mcp::identity::{
    McpAgentTool, McpToolNamingServer, ToolDiscoveryMetadata, mcp_agent_tool_names, mcp_remote_tool_descriptor,
    mcp_server_tool_prefix, tag_mcp_agent_tool,
};
use aiden_mcp::inventory::GuardedMcpInventory;
use aiden_mcp::resources::{McpResourceTool, create_mcp_resource_tool};
use aiden_mcp::result::mcp_agent_tool_presentation_for_tool;
use aiden_mcp::rpc::McpClient;
use aiden_mcp::schema::normalize_mcp_tool_input_schema;
use aiden_mcp::server::McpServer;
use aiden_mcp::turn::{McpRemoteToolEntry, build_mcp_tool, mcp_namespace};

use super::apps::ToolApp;
use super::reconnect::{LiveClientReconnector, ReconnectingResourceClient};
use super::tool_catalogs::shows_resources;
use super::{
    BuiltMcpTools, ComposioMcpAgentTool, LiveMcpAgentTool, McpResourceAgentTool, ServerCatalog, ServerTools,
    composio_service_inventory, tool_title, utf16_prefix,
};
use crate::prompt::snapshot_mcp_server_instructions;

impl LiveClientReconnector {
    /// One listed server's tools: the exposure plan, names against the whole configuration, server
    /// instructions and (when the server declares the capability) its resources tool.
    pub(super) fn server_tools(
        &self,
        server: &McpServer,
        naming: &[McpToolNamingServer],
        catalog: ServerCatalog,
        lease: &McpConfigurationLease,
    ) -> ServerTools {
        let ServerCatalog { client, generation, inventory: guarded, identity, resources, instructions } = catalog;
        // NOTE R-github: the catalog Composio connection offers one `composio` service tool over
        // its live inventory (`createComposioServiceAgentTool`), never its raw operations, and no
        // resources tool.
        let composio = aiden_composio::service_tool::is_composio_service_server(server);
        let guarded = if composio { composio_service_inventory(server, guarded) } else { guarded };
        let raw_names: Vec<String> = guarded
            .tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        // Hidden tools are never built; a server that offers the model nothing offers no
        // resources either.
        let Some(plan) = plan_mcp_server_exposure(Some(server.exposure), &server.hidden_tools, &raw_names) else {
            return ServerTools::default();
        };
        let self_naming = McpToolNamingServer::new(server.id.clone(), server.name.clone());
        // Tool names depend on the configured servers only through this prefix.
        let tool_prefix = mcp_server_tool_prefix(&self_naming, naming);
        // The resource tool keeps a per-turn resource listing, so it is always new.
        let resource_tool = shows_resources(server, resources).then(|| {
            Arc::new(create_mcp_resource_tool(
                server,
                Arc::new(ReconnectingResourceClient {
                    server: server.clone(),
                    generation,
                    cached_client: client.clone(),
                    reconnector: self.clone(),
                }),
                lease.clone(),
            ))
        });

        // Same client, same inventory, same server identity and a still-current lease: reuse the
        // very same tool objects, so per-tool work is not redone. A provider-authenticated
        // connector runs per attended operation (no cached client in `agentContextFor`), so it is
        // never memoized.
        let memoize = server.auth_provider.is_none();
        let key = Value::Array(vec![
            Value::from(server.id.as_str()),
            Value::from(server.name.as_str()),
            server.description.as_deref().map_or(Value::Null, Value::from),
            Value::from(tool_prefix.as_str()),
            Value::from(server.exposure.as_str()),
            Value::Array(server.hidden_tools.iter().map(|tool| Value::from(tool.as_str())).collect()),
        ]);
        let dependencies = [
            Dependency::identity(client.clone().map_or_else(|| Arc::clone(&identity), |client| client as _)),
            Dependency::identity(identity),
            Dependency::equal(key),
            Dependency::equal(Value::Bool(resource_tool.is_some())),
            // Tools built for a watch keep its transport boundary, so they are never an attended
            // turn's.
            Dependency::equal(
                aiden_mcp::inventory::bot_connector_inventory_server()
                    .map_or(Value::Null, |id| Value::from(id.as_str())),
            ),
        ];
        let reused = if memoize { self.built.get(&server.id, &dependencies) } else { None };
        let built = match reused {
            Some(built) => built,
            None => {
                let mut built = self.build_server_tools(
                    server,
                    client.as_ref(),
                    generation,
                    &guarded,
                    instructions.as_deref(),
                    &plan,
                    &raw_names,
                    naming,
                    tool_prefix,
                    resource_tool.as_ref().map(|tool| tool.name().to_owned()),
                    lease,
                );
                if composio {
                    built.tools = built
                        .tools
                        .iter()
                        .map(|tool| {
                            Arc::new(ComposioMcpAgentTool {
                                name: tool.name().to_owned(),
                                label: tool.label().to_owned(),
                                description: tool.description().to_owned(),
                                parameters: tool.parameters().clone(),
                                server: server.clone(),
                                client: client.clone(),
                                generation,
                                reconnector: self.clone(),
                                inventory_cache: Arc::clone(&self.inventory_cache),
                                lease: lease.clone(),
                            }) as Arc<dyn AgentTool>
                        })
                        .collect();
                }
                let built = Arc::new(built);
                if memoize {
                    let lease = lease.clone();
                    self.built.set(
                        &server.id,
                        &dependencies,
                        Arc::new(move || lease.assert_current().is_ok()),
                        Arc::clone(&built),
                    );
                }
                built
            }
        };

        let mut metadata = built.metadata.clone();
        let mut exec: HashMap<String, Arc<dyn AgentTool>> =
            built.metadata.iter().map(|tool| tool.name.clone()).zip(built.tools.iter().cloned()).collect();
        if let Some(resource_tool) = resource_tool {
            let name = resource_tool.name().to_owned();
            metadata.push(mark_mcp_tool_exposure(
                McpAgentTool {
                    label: Some(resource_tool.label().to_owned()),
                    description: resource_tool.description().to_owned(),
                    ..McpAgentTool::host(name.clone())
                },
                built.discovery.clone(),
                &plan,
            ));
            exec.insert(
                name,
                Arc::new(McpResourceAgentTool { tool: resource_tool, parameters: McpResourceTool::parameters() })
                    as Arc<dyn AgentTool>,
            );
        }
        ServerTools { metadata, exec, from_cache: false }
    }

    /// Build one server's agent tools (the non-memoized half of `agentContextFor`): each carries
    /// its MCP identity and the exact `tools/list` entry it was built from.
    #[allow(clippy::too_many_arguments, reason = "the TS closure's captured inputs, kept explicit")]
    fn build_server_tools(
        &self,
        server: &McpServer,
        client: Option<&Arc<McpClient>>,
        generation: u64,
        guarded: &GuardedMcpInventory,
        instructions: Option<&str>,
        plan: &aiden_mcp::exposure::McpServerExposurePlan,
        raw_names: &[String],
        naming: &[McpToolNamingServer],
        tool_prefix: String,
        resource_tool_name: Option<String>,
        lease: &McpConfigurationLease,
    ) -> BuiltMcpTools {
        let self_naming = McpToolNamingServer::new(server.id.clone(), server.name.clone());
        // Named against the full inventory, so leaving one tool out never renames another.
        let names = mcp_agent_tool_names(&self_naming, naming, raw_names);
        let mut offered: Vec<(String, &Value)> = Vec::new();
        for tool_name in &plan.tools {
            let Some(raw_tool) =
                guarded.tools.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some(tool_name))
            else {
                continue;
            };
            // An MCP App's app-only tools are for the app, never the model.
            if !mcp_tool_visible_to_model(raw_tool) {
                continue;
            }
            let Some(generated_name) = names.get(tool_name).cloned() else {
                continue;
            };
            offered.push((generated_name, raw_tool));
        }
        let mut snapshot_names: Vec<String> = offered.iter().map(|(name, _)| name.clone()).collect();
        if let Some(resource_tool_name) = resource_tool_name {
            snapshot_names.push(resource_tool_name);
        }
        let instructions = snapshot_mcp_server_instructions(&server.id, &server.name, &snapshot_names, instructions);
        // One namespace record per server: every tool references it.
        let discovery = ToolDiscoveryMetadata {
            namespace: mcp_namespace(&server.id),
            // JS `slice` counts UTF-16 code units.
            label: Some(utf16_prefix(&server.name, 64))
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| "MCP service".to_owned()),
            // The tool-name prefix doubles as a namespace alias (`describeNamespace("github")`).
            alias: Some(tool_prefix),
            description: server
                .description
                .as_deref()
                .filter(|description| !description.is_empty())
                .map(|description| utf16_prefix(description, 1024)),
            instructions: instructions.map(|snapshot| snapshot.instructions),
        };

        let mut metadata: Vec<McpAgentTool> = Vec::new();
        let mut tools: Vec<Arc<dyn AgentTool>> = Vec::new();
        for (generated_name, raw_tool) in offered {
            let tool_name = raw_tool.get("name").and_then(Value::as_str).unwrap_or_default();
            let input_schema = raw_tool.get("inputSchema");
            let presentation = mcp_agent_tool_presentation_for_tool(&server.name, raw_tool);
            let built = build_mcp_tool(
                server,
                tool_name,
                generated_name.clone(),
                &discovery,
                plan,
                McpRemoteToolEntry {
                    title: tool_title(raw_tool),
                    description: raw_tool.get("description").and_then(Value::as_str),
                    output_schema: raw_tool.get("outputSchema"),
                },
            );
            metadata.push(tag_mcp_agent_tool(built, mcp_remote_tool_descriptor(raw_tool)));
            let parameters = input_schema.map(normalize_mcp_tool_input_schema).unwrap_or_else(|| {
                let mut empty = Object::new();
                empty.insert("type", Value::from("object"));
                empty.insert("properties", Value::Object(Object::new()));
                Value::Object(empty)
            });
            tools.push(Arc::new(LiveMcpAgentTool {
                name: generated_name,
                label: presentation.label,
                description: presentation.description,
                parameters,
                remote_name: tool_name.to_owned(),
                server: server.clone(),
                generation,
                client: client.cloned(),
                reconnector: self.clone(),
                guard: guarded.guard.clone(),
                inventory_cache: Arc::clone(&self.inventory_cache),
                lease: lease.clone(),
                app: self.connector_apps.then(|| ToolApp::of(raw_tool)).flatten(),
            }) as Arc<dyn AgentTool>);
        }
        BuiltMcpTools { tools, metadata, discovery }
    }
}

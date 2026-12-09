//! port-of: main/services/assistant/mcp-tool.test.ts
//!
//! The agent's `list_mcp_servers` tool, reached from the app (S-final2).

use crate::scheduled_storage_mcp::{recorded_runs, run_field, save_scheduled_task};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_scheduled::ScheduledViewHost as _;

/// `assistant/mcp-tool.test.ts` reached from the app (rust-only e2e, S-final2): an ordinary chat
/// declares `list_mcp_servers` with `schedule_task`, and the agent reads the enabled connectors'
/// exact ids with the host's instruction; a switched-off one is not listed.
#[test]
fn the_agent_lists_enabled_mcp_servers_for_an_automation() {
    use aiden_mcp::server::{McpServer, McpTransport};
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let server = |id: &str, name: &str, enabled: bool| McpServer {
        id: id.to_owned(),
        name: name.to_owned(),
        transport: McpTransport::Http,
        url: Some("http://127.0.0.1:9/mcp".to_owned()),
        enabled,
        ..McpServer::default()
    };
    let values: Vec<aiden_json::Value> = [server("mcp-gmail", "Gmail", true), server("mcp-off", "Paused", false)]
        .iter()
        .map(McpServer::to_value)
        .collect();
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert("mcpServers", aiden_json::Value::Array(values.clone()));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save mcpServers");

    let scenario = app
        .provider
        .enqueue_tool_scenario(aiden_e2e::ToolScenario {
            prompt: "Which connectors can an automation use?".to_owned(),
            calls: vec![aiden_e2e::ScriptedCall {
                name: "list_mcp_servers".to_owned(),
                arguments: aiden_json::Object::new(),
            }],
            final_text: "Gmail is available.".to_owned(),
        })
        .expect("enqueue the listing");
    app.send("Which connectors can an automation use?");
    app.wait_until("the listing turn", |_| scenario.state().completed);
    let state = scenario.state();
    assert_eq!(state.error, None);
    let result = state.results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(result.contains(r#"\"id\":\"mcp-gmail\""#) || result.contains(r#""id":"mcp-gmail""#), "{result}");
    assert!(result.contains("enabled_servers_available"), "{result}");
    assert!(result.contains("Use exact server ids only in schedule_task.mcpServerIds"), "{result}");
    assert!(!result.contains("mcp-off"), "a switched-off server is not offered: {result}");

    // A scheduled run never schedules, so it gets neither tool (`schedulingAllowed` is off).
    let prompt = "Scheduled e2e: no connector listing here.";
    let (task_id, _) = save_scheduled_task(&mut app, "No listing", prompt);
    let id = task_id.clone();
    app.h.update(|s, _| s.scheduled_run_now(id.clone()));
    app.wait_until("the run", |a| recorded_runs(a, &task_id).iter().any(|r| run_field(r, "result") == Some("success")));
    let tool_names = |needle: &str| -> Vec<String> {
        app.provider
            .requests()
            .iter()
            .filter(|r| aiden_json::to_string(&r.body).contains(needle))
            .flat_map(|r| {
                let body: serde_json::Value = serde_json::from_str(&aiden_json::to_string(&r.body)).unwrap_or_default();
                body["tools"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let ordinary = tool_names("Which connectors can an automation use?");
    assert!(ordinary.iter().any(|name| name == "list_mcp_servers"), "{ordinary:?}");
    let scheduled = tool_names(prompt);
    assert!(!scheduled.is_empty(), "the scheduled run declared tools");
    assert!(!scheduled.iter().any(|name| name == "list_mcp_servers" || name == "schedule_task"), "{scheduled:?}");
}

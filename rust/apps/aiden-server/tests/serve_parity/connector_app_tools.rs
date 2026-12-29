//! rust-only: a connector app's own tools are for the app, which serve never shows, so no model is
//! offered them. Main's CLI offers them (`packages/cli/src/mcp.ts:812-870`).

use aiden_server::serve_parity::mcp_and_oauth::CliMcpPool;
use serde_json::{Value, json};

use super::mcp_and_oauth::http_mcp_server;
use super::support::temp_dir;

fn tools() -> Vec<Value> {
    vec![
        json!({ "name": "show_board", "_meta": { "ui": { "resourceUri": "ui://board" } } }),
        json!({ "name": "move_card", "_meta": { "ui": { "visibility": ["app"] } } }),
    ]
}

/// rust-only: a connector's model gets only the tools meant for it
#[tokio::test]
async fn an_apps_own_tools_are_not_offered_to_the_model() {
    let temp = temp_dir();
    let (server, _requests) = http_mcp_server(tools()).await;
    let url = format!("{}/mcp", server.base_url());
    let board = json!({ "id": "board", "name": "Board", "transport": "http", "url": url, "enabled": true });
    let pool = CliMcpPool::new(temp.path());
    let offered = pool.agent_tools(&board).await.unwrap();
    pool.close().await;
    assert_eq!(offered.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), ["board__show_board"]);
}

/// rust-only: Composio's one tool neither lists nor calls an app's own tool
#[tokio::test]
async fn composio_neither_lists_nor_calls_an_apps_own_tool() {
    let temp = temp_dir();
    let (server, requests) = http_mcp_server(tools()).await;
    let url = format!("{}/mcp", server.base_url());
    let composio = json!({
        "id": "preset-composio", "presetId": "composio", "name": "Composio", "transport": "http", "url": url,
        "enabled": true,
    });
    let pool = CliMcpPool::new(temp.path());
    let offered = pool.agent_tools(&composio).await.unwrap();
    let described = offered[0].execute("c0", json!({ "action": "describe" })).await.unwrap();
    let names: Vec<&Value> = described["tools"].as_array().unwrap().iter().map(|tool| &tool["name"]).collect();
    assert_eq!(names, ["show_board"]);
    let refused = offered[0].execute("c1", json!({ "action": "call", "tool": "move_card" })).await.unwrap_err();
    assert!(refused.contains("no longer enabled"), "{refused}");
    pool.close().await;
    assert!(!requests.lock().unwrap().iter().any(|request| request["method"] == "tools/call"));
}

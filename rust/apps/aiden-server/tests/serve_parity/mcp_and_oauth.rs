//! port-of: packages/cli/tests/parity.test.mjs

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_server::serve_parity::credentials::InsightCredentials;
use aiden_server::serve_parity::mcp_and_oauth::{
    CliMcpPool, MCP_FIELD_SECRET_PREFIX, McpLoginOptions, McpOAuthLoopback, cli_mcp_oauth_loopback, cli_mcp_presets,
    http_get, is_mac_app_connector, mcp_command, mcp_command_with_warnings, mcp_credential_id,
    mcp_credential_signature, mcp_login, mcp_oauth_binding_for_server, migrate_aiden_mcp_config,
    migrate_aiden_mcp_config_with_hooks, prune_retired_mcp_servers, resolve_client_secret, start_mcp_extension,
    validate_mcp_server,
};
use aiden_server::serve_parity::state::{acquire_lease, atomic_json, http_request, read_json_value};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::serve_parity::support::{FakeOAuthOptions, FakeOAuthServer, LoopbackServer, temp_dir};

pub async fn http_mcp_server(tools: Vec<Value>) -> (LoopbackServer, Arc<Mutex<Vec<Value>>>) {
    let reqs = Arc::new(Mutex::new(Vec::<Value>::new()));
    let reqs_c = Arc::clone(&reqs);
    let srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
        let req: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
        reqs_c.lock().unwrap().push(req.clone());
        let id = req.get("id").cloned().unwrap_or(json!(1));
        match req.get("method").and_then(Value::as_str).unwrap_or("") {
            "initialize" => (
                200,
                "application/json".into(),
                json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2024-11-05" } }).to_string(),
            ),
            "tools/list" => (
                200,
                "application/json".into(),
                json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools } }).to_string(),
            ),
            "tools/call" => (
                200,
                "application/json".into(),
                json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": "ok" }] } })
                    .to_string(),
            ),
            _ => (200, "application/json".into(), json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string()),
        }
    })
    .await;
    (srv, reqs)
}

fn write_stdio_mcp_script(dir: &Path, name: &str, js_body: &str) -> String {
    let script = dir.join(name);
    fs::write(&script, js_body).unwrap();
    script.to_string_lossy().to_string()
}

pub fn write_json_arg(dir: &Path, name: &str, value: &Value) -> String {
    let p = dir.join(name);
    fs::write(&p, serde_json::to_string_pretty(value).unwrap()).unwrap();
    p.to_string_lossy().to_string()
}

fn random_loopback() -> McpOAuthLoopback {
    McpOAuthLoopback { port: 0, redirect_uri: "http://127.0.0.1/callback".to_owned(), timeout_ms: 10_000 }
}

pub async fn follow_oauth_authorize(auth_url: String) {
    let cancel = tokio_util::sync::CancellationToken::new();
    if let Ok(resp) = http_request("GET", &auth_url, &[], Vec::new(), Duration::from_secs(10), false, &cancel).await
        && let Some(loc) = resp.headers.get("location").cloned()
    {
        let _ignored = http_get(&loc, None).await;
    }
}

/// ts: MCP validates transports and redacts configured secrets from listing
#[tokio::test]
async fn mcp_validates_transports_and_redacts_configured_secrets_from_listing() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();

    // The `validateMcpServer` rejections of parity.test.mjs:598-605, and the rest of its rules.
    let base = json!({ "id": "remote", "name": "Remote", "transport": "stdio", "command": "node", "enabled": true });
    let http = |url: Value| json!({ "transport": "http", "url": url });
    for (change, refusal) in [
        (http(json!("http://example.com")), "needs HTTPS"),
        (http(json!("https://me:pass@example.com")), "needs HTTPS"),
        (http(json!("https://example.com/#part")), "needs HTTPS"),
        (http(Value::Null), "needs a url"),
        (http(json!("not a url")), "not a valid URL"),
        (json!({ "transport": "sse", "url": "https://example.com/sse" }), "Unknown MCP transport"),
        (json!({ "id": "../remote" }), "server id must"),
        (json!({ "id": 123 }), "string id"),
        (json!({ "id": null }), "string id"),
        (json!({ "id": "+remote" }), "id cannot begin with"),
        (json!({ "id": "-remote" }), "id cannot begin with"),
        (json!({ "name": "-Remote" }), "name cannot begin with"),
        (json!({ "enabled": null }), "boolean enabled flag"),
        (json!({ "args": ["ok", 1] }), "command or arguments"),
        (json!({ "env": { "PORT": 80 } }), "string maps"),
        (json!({ "authProvider": "openai" }), "do not apply to the CLI"),
        (json!({ "presetId": "github" }), "invalid identity"),
    ] {
        let mut server = base.clone();
        server.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        let error = validate_mcp_server(&server).unwrap_err();
        assert!(error.contains(refusal), "{server}: {error}");
    }

    let srv_file = write_json_arg(
        &dir,
        "local-srv.json",
        &json!({
            "id": "local",
            "name": "Local",
            "transport": "stdio",
            "command": "node",
            "enabled": false,
            "env": { "SECRET": "do-not-list" }
        }),
    );
    let added = mcp_command(&dir, &["add".into(), srv_file]).await.unwrap();
    assert_eq!(added, json!({ "saved": "local" }));

    // Listing redacts configured secrets:
    let listed = mcp_command(&dir, &["list".into()]).await.unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let serialized = serde_json::to_string(&listed).unwrap();
    assert!(!serialized.contains("do-not-list"));

    // Remove empties the list:
    mcp_command(&dir, &["remove".into(), "local".into()]).await.unwrap();
    assert_eq!(mcp_command(&dir, &["list".into()]).await.unwrap(), json!([]));
}

/// ts: CLI Composio offers one service and follows vendor operations while revoked keys fence old tools
#[tokio::test]
async fn cli_composio_offers_one_service_and_follows_vendor_operations_while_revoked_keys_fence_old_tools() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let key_valid = Arc::new(AtomicBool::new(true));
    let key_valid_c = Arc::clone(&key_valid);
    let offer_tool = Arc::new(AtomicBool::new(true));
    let offer_tool_c = Arc::clone(&offer_tool);
    let server = LoopbackServer::start_sync(move |_method, _path, headers, body| {
        let auth = headers.get("x-api-key").or_else(|| headers.get("authorization")).cloned().unwrap_or_default();
        if !key_valid_c.load(Ordering::SeqCst) || auth.is_empty() {
            return (401, "application/json".into(), json!({ "error": "revoked" }).to_string());
        }
        let req: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
        let id = req.get("id").cloned().unwrap_or(json!(1));
        match req.get("method").and_then(Value::as_str).unwrap_or("") {
            "initialize" => (
                200,
                "application/json".into(),
                json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2024-11-05" } }).to_string(),
            ),
            "tools/list" => {
                let tools = if offer_tool_c.load(Ordering::SeqCst) {
                    vec![json!({
                        "name": "COMPOSIO_SEARCH_TOOLS",
                        "description": "Search vendor operations",
                        "inputSchema": { "type": "object", "properties": { "query": { "type": "string" } } }
                    })]
                } else {
                    Vec::new()
                };
                (
                    200,
                    "application/json".into(),
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools } }).to_string(),
                )
            }
            "tools/call" => (
                200,
                "application/json".into(),
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "content": [{ "type": "text", "text": "vendor-op-ok" }] }
                })
                .to_string(),
            ),
            _ => (200, "application/json".into(), json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string()),
        }
    })
    .await;

    let composio = json!({
        "id": "preset-composio",
        "presetId": "composio",
        "name": "Composio",
        "transport": "http",
        "url": format!("{}/mcp", server.base_url()),
        "headers": { "x-api-key": "comp_live_key" },
        "enabled": true
    });
    let pool = CliMcpPool::new(&dir);
    let inspected = pool.inspect_tools(&composio).await.unwrap();
    assert_eq!(inspected.len(), 1);
    assert_eq!(inspected[0]["name"], "composio");
    let tools = pool.agent_tools(&composio).await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "composio");
    let described = tools[0].execute("c0", json!({ "action": "describe" })).await.unwrap();
    assert_eq!(described["tools"][0]["name"], "COMPOSIO_SEARCH_TOOLS");
    let ok = tools[0]
        .execute("c1", json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": { "query": "github" } }))
        .await
        .unwrap();
    assert!(serde_json::to_string(&ok).unwrap().contains("vendor-op-ok"));

    // Vendor removing an operation fences calling it:
    offer_tool.store(false, Ordering::SeqCst);
    let removed_err = tools[0]
        .execute(
            "c1b",
            json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": { "query": "github" } }),
        )
        .await
        .unwrap_err();
    assert!(removed_err.contains("no longer enabled"), "{removed_err}");
    offer_tool.store(true, Ordering::SeqCst);

    // Revoking key fences previously obtained tool handles:
    key_valid.store(false, Ordering::SeqCst);
    let err = tools[0]
        .execute("c2", json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": { "query": "github" } }))
        .await
        .unwrap_err();
    assert!(
        err.contains("401") || err.to_lowercase().contains("revoked") || err.to_lowercase().contains("unauthorized"),
        "{err}"
    );
    pool.close().await;
    server.close();
}

/// ts: MCP presets leave out Mac app connectors, which the desktop app sets up
#[tokio::test]
async fn mcp_presets_leave_out_mac_app_connectors_which_the_desktop_app_sets_up() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let presets = cli_mcp_presets();
    assert!(!presets.is_empty());
    for preset in &presets {
        assert!(!is_mac_app_connector(preset));
        let id = preset.get("id").and_then(Value::as_str).unwrap_or("");
        assert!(!id.contains("apple-notes") && id != "imcp");
        assert_eq!(preset.get("transport").and_then(Value::as_str), Some("http"));
    }
    let imcp = json!({ "id": "preset-imcp", "presetId": "imcp", "transport": "stdio", "command": "/Applications/iMCP.app/server", "enabled": true });
    assert!(is_mac_app_connector(&imcp));
    atomic_json(&dir.join("aiden-mcp.json"), &json!([imcp.clone()])).unwrap();
    let pool = CliMcpPool::new(&dir);
    assert!(pool.list_servers().await.unwrap().is_empty());
    assert!(pool.connection(&imcp).await.is_err());
    pool.close().await;
}

/// ts: MCP paginates tools, fences schema drift, and terminates its stdio transport
#[tokio::test]
async fn mcp_paginates_tools_fences_schema_drift_and_terminates_its_stdio_transport() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let pid_file = dir.join("stdio.pid");
    let script = write_stdio_mcp_script(
        &dir,
        "paginated-mcp.mjs",
        &format!(
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
fs.appendFileSync({pid_path:?}, String(process.pid) + '\n');
let listCount = 0;
const rl = readline.createInterface({{ input: process.stdin }});
rl.on('line', (line) => {{
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {{
    process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ protocolVersion: '2024-11-05', capabilities: {{ tools: {{ listChanged: true }} }} }} }}) + '\n');
  }} else if (msg.method === 'tools/list') {{
    const cursor = msg.params?.cursor;
    if (!cursor) {{
      listCount += 1;
      const schemaType = listCount > 1 ? 'number' : 'string';
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0', id: msg.id,
        result: {{
          tools: [{{ name: 'first', description: 'a', inputSchema: {{ type: 'object', properties: {{ x: {{ type: schemaType }} }} }} }}],
          nextCursor: 'p2'
        }}
      }}) + '\n');
    }} else {{
      process.stdout.write(JSON.stringify({{
        jsonrpc: '2.0', id: msg.id,
        result: {{
          tools: [{{
            name: 'second',
            description: 'b',
            inputSchema: {{
              type: 'object',
              properties: {{
                value: {{ type: 'string' }},
                count: {{ type: ['integer', 'null'], format: 'uint32', minimum: 0, maximum: 4294967295 }}
              }}
            }}
          }}]
        }}
      }}) + '\n');
    }}
  }} else if (msg.method === 'tools/call') {{
    if (msg.params?.arguments?.value === 'fail') {{
      process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, error: {{ code: -32000, message: 'Diagnostic failure' }} }}) + '\n');
      return;
    }}
    process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: msg.id, result: {{ content: [{{ type: 'text', text: 'Echo ' + (msg.params?.arguments?.value ?? msg.params.name) }}] }} }}) + '\n');
    process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', method: 'notifications/tools/list_changed' }}) + '\n');
  }}
}});
"#,
            pid_path = pid_file.to_string_lossy().to_string()
        ),
    );
    let server = json!({
        "id": "stdio-demo",
        "name": "Stdio Demo",
        "transport": "stdio",
        "command": "node",
        "args": [script],
        "enabled": true
    });
    let pool = CliMcpPool::new(&dir);
    let inventory = pool.inspect_tools(&server).await.unwrap();
    let inv_names: Vec<&str> = inventory.iter().filter_map(|t| t.get("name").and_then(Value::as_str)).collect();
    assert_eq!(inv_names, vec!["first", "second"]);
    assert_eq!(inventory[1]["inputSchema"]["properties"]["count"]["format"], json!("uint32"));

    let tools = pool.agent_tools(&server).await.unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].name, "stdio-demo__first");
    assert_eq!(tools[1].name, "stdio-demo__second");
    let conn = pool.connection(&server).await.unwrap();
    let list_version = conn.list_changed_version();
    let first = tools[1].execute("c1", json!({ "value": "works" })).await.unwrap();
    assert!(serde_json::to_string(&first).unwrap().contains("Echo works"));
    assert!(
        conn.wait_for_list_changed(list_version, Duration::from_secs(5)).await,
        "expected stdio server to emit notifications/tools/list_changed"
    );
    let fail_err = tools[1].execute("failure", json!({ "value": "fail" })).await.unwrap_err();
    assert!(fail_err.contains("Diagnostic failure"), "{fail_err}");

    let drift_err = tools[0].execute("c2", json!({ "x": "hi" })).await.unwrap_err();
    assert!(drift_err.to_lowercase().contains("drift") || drift_err.to_lowercase().contains("changed"));

    let pids: Vec<u32> = fs::read_to_string(&pid_file)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().parse::<u32>().unwrap())
        .collect();
    assert_eq!(pids.len(), 1, "one transport per server: {pids:?}");
    let child_pid = pids[0];
    pool.close().await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!aiden_server::serve_parity::state::pid_alive(child_pid));
}

/// ts: MCP reuses a live inventory until tools/list_changed, fails closed on drift or config change, and admits large servers
///
/// Reuse until the notification is checked with a stdio server above. Nothing listens for notifications
/// of a server reached over HTTP, so its tools are listed before every call (mcp-tool-inventory.ts:611-612).
#[tokio::test]
async fn mcp_reuses_live_inventory_until_list_changed_fails_closed_on_drift_and_admits_large_servers() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();

    // Watched server whose tool list drifts when `notify` is sent:
    let drifted = Arc::new(AtomicBool::new(false));
    let drifted_c = Arc::clone(&drifted);
    let watched_list_count = Arc::new(AtomicUsize::new(0));
    let wlc = Arc::clone(&watched_list_count);
    let watched_srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
        let req: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
        let id = req.get("id").cloned().unwrap_or(json!(1));
        match req.get("method").and_then(Value::as_str).unwrap_or("") {
            "initialize" => (
                200,
                "application/json".into(),
                json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2024-11-05" } }).to_string(),
            ),
            "tools/list" => {
                wlc.fetch_add(1, Ordering::SeqCst);
                let desc = if drifted_c.load(Ordering::SeqCst) { "Echo drifted" } else { "Echo original" };
                (
                    200,
                    "application/json".into(),
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "tools": [{
                                "name": "echo",
                                "description": desc,
                                "inputSchema": { "type": "object", "properties": { "value": { "type": "string" } } }
                            }]
                        }
                    })
                    .to_string(),
                )
            }
            "tools/call" => {
                let val = req["params"]["arguments"]["value"].as_str().unwrap_or("");
                if val == "notify" {
                    drifted_c.store(true, Ordering::SeqCst);
                }
                (
                    200,
                    "application/json".into(),
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "content": [{ "type": "text", "text": format!("Echo {val}") }] }
                    })
                    .to_string(),
                )
            }
            _ => (200, "application/json".into(), json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string()),
        }
    })
    .await;

    // Large server with 300 tools (over former 128-tool cap, within shared 512-tool limit):
    let many_tools: Vec<Value> = (0..300)
        .map(|i| json!({ "name": format!("t_{i}"), "description": "d", "inputSchema": { "type": "object", "properties": {} } }))
        .collect();
    let (large_srv, _large_reqs) = http_mcp_server(many_tools).await;

    let watched_cfg = json!({
        "id": "watched",
        "name": "Watched",
        "transport": "http",
        "url": format!("{}/mcp", watched_srv.base_url()),
        "enabled": true
    });
    let large_cfg = json!({
        "id": "large",
        "name": "Large",
        "transport": "http",
        "url": format!("{}/mcp", large_srv.base_url()),
        "enabled": true
    });
    atomic_json(&dir.join("aiden-mcp.json"), &json!([watched_cfg, large_cfg])).unwrap();

    let pool = CliMcpPool::new(&dir);
    let tools = pool.agent_tools(&watched_cfg).await.unwrap();
    let lists_after_open = watched_list_count.load(Ordering::SeqCst);
    assert!(lists_after_open >= 1);
    let r1 = tools[0].execute("a", json!({ "value": "one" })).await.unwrap();
    assert!(r1.to_string().contains("Echo one"), "{r1}");
    let r2 = tools[0].execute("b", json!({ "value": "two" })).await.unwrap();
    assert!(r2.to_string().contains("Echo two"), "{r2}");
    assert!(watched_list_count.load(Ordering::SeqCst) > lists_after_open + 1, "each call looks at the tools of now");

    // The server changes its tools: the next call reads them and fails closed.
    let _ = tools[0].execute("c", json!({ "value": "notify" })).await.unwrap();
    let drift_err = tools[0].execute("d", json!({ "value": "stale" })).await.unwrap_err();
    assert!(drift_err.contains("changed"), "{drift_err}");
    assert!(watched_list_count.load(Ordering::SeqCst) > lists_after_open);

    // Over the former 128-tool cap, within the shared 512-tool inventory limit:
    assert_eq!(pool.inspect_tools(&large_cfg).await.unwrap().len(), 300);

    // A configuration edit fences existing tools without a notification:
    let fresh = pool.agent_tools(&watched_cfg).await.unwrap();
    let mut edited = watched_cfg.clone();
    edited["description"] = json!("Edited");
    atomic_json(&dir.join("aiden-mcp.json"), &json!([edited, large_cfg])).unwrap();
    let edit_err = fresh[0].execute("e", json!({ "value": "edited" })).await.unwrap_err();
    assert!(edit_err.contains("changed") || edit_err.contains("disabled"), "{edit_err}");

    pool.close().await;
    watched_srv.close();
    large_srv.close();
}

/// ts: MCP withholds servers switched off for the model and hidden tools, without renaming the rest
#[tokio::test]
async fn mcp_withholds_servers_switched_off_for_the_model_and_hidden_tools_without_renaming_the_rest() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let (srv, _reqs) = http_mcp_server(vec![
        json!({ "name": "keep_me", "description": "visible", "inputSchema": { "type": "object" } }),
        json!({ "name": "hide_me", "description": "hidden", "inputSchema": { "type": "object" } }),
    ])
    .await;
    let enabled_cfg = json!({
        "id": "vis",
        "name": "Vis",
        "transport": "http",
        "url": format!("{}/mcp", srv.base_url()),
        "enabled": true,
        "hiddenTools": ["hide_me"]
    });
    let pool = CliMcpPool::new(&dir);
    let tools = pool.agent_tools(&enabled_cfg).await.unwrap();
    let names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
    assert_eq!(names.len(), 1);
    assert!(names[0].contains("keep_me"));
    assert!(!names[0].contains("hide_me"));

    // Disabled server yields zero tools when started via extension:
    let mut off_cfg = enabled_cfg.clone();
    off_cfg["enabled"] = json!(false);
    atomic_json(&dir.join("aiden-mcp.json"), &json!([off_cfg])).unwrap();
    let (ext_pool, ext_tools, _stderr) = start_mcp_extension(&dir, 2_000).await;
    assert!(ext_tools.is_empty());
    ext_pool.close().await;
    pool.close().await;
    srv.close();
}

/// ts: MCP connections survive token refreshes, rebuild on sign-out, and connect once under concurrency
#[tokio::test]
async fn mcp_connections_survive_token_refreshes_rebuild_on_sign_out_and_connect_once_under_concurrency() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let init_count = Arc::new(AtomicUsize::new(0));
    let ic = Arc::clone(&init_count);
    let call_auths = Arc::new(Mutex::new(Vec::<String>::new()));
    let ca = Arc::clone(&call_auths);
    let srv = LoopbackServer::start_sync(move |_m, _p, headers, body| {
        let req: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
        let id = req.get("id").cloned().unwrap_or(json!(1));
        match req.get("method").and_then(Value::as_str).unwrap_or("") {
            "initialize" => {
                ic.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    "application/json".into(),
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2024-11-05" } }).to_string(),
                )
            }
            "tools/list" => (
                200,
                "application/json".into(),
                json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [{ "name": "ping", "inputSchema": { "type": "object" } }] } }).to_string(),
            ),
            "tools/call" => {
                if let Some(auth) = headers.get("authorization") {
                    ca.lock().unwrap().push(auth.clone());
                }
                (
                    200,
                    "application/json".into(),
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": "pong" }] } }).to_string(),
                )
            }
            _ => (200, "application/json".into(), json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string()),
        }
    })
    .await;
    let cfg = json!({
        "id": "remote",
        "name": "Remote",
        "transport": "http",
        "url": format!("{}/mcp", srv.base_url()),
        "enabled": true,
        "oauth": true
    });
    atomic_json(&dir.join("aiden-mcp.json"), &json!([cfg])).unwrap();
    let cred_id = mcp_credential_id(&cfg);
    let creds = InsightCredentials::new(&dir);
    let store_tok = |tok: &str, grant: &str| {
        json!({
            "authorizationBinding": mcp_oauth_binding_for_server(&cfg).unwrap(),
            "grantId": grant,
            "clientInformation": { "client_id": "registered" },
            "tokens": { "access_token": tok, "token_type": "Bearer" }
        })
        .to_string()
    };
    creds.write(&cred_id, &store_tok("first", "sign-in-1")).await.unwrap();

    let pool = CliMcpPool::new(&dir);
    let client = pool.connection(&cfg).await.unwrap();
    let tools = pool.agent_tools(&cfg).await.unwrap();
    let _ = tools[0].execute("before", json!({})).await.unwrap();

    // Token refresh (same grantId) keeps the live transport AND sends the updated persisted token:
    creds.write(&cred_id, &store_tok("refreshed", "sign-in-1")).await.unwrap();
    let retained = pool.connection(&cfg).await.unwrap();
    assert!(Arc::ptr_eq(&retained, &client), "a token refresh keeps the live transport");
    let _ = tools[0].execute("after", json!({})).await.unwrap();
    assert_eq!(init_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        *call_auths.lock().unwrap(),
        vec!["Bearer first".to_owned(), "Bearer refreshed".to_owned()],
        "the retained transport sends the current persisted token"
    );

    // Sign-out via `mcp logout` refuses without contacting the server at all:
    mcp_command(&dir, &["logout".into(), "remote".into()]).await.unwrap();
    let err = pool.connection(&cfg).await.err().unwrap();
    assert!(err.contains("aiden mcp login remote"), "{err}");
    assert_eq!(init_count.load(Ordering::SeqCst), 1);

    // Concurrent reconnect under a new sign-in (new grantId) shares one reconnect:
    creds.write(&cred_id, &store_tok("second-account", "sign-in-2")).await.unwrap();
    let (first, second) = tokio::join!(pool.connection(&cfg), pool.connection(&cfg));
    let (first, second) = (first.unwrap(), second.unwrap());
    assert!(Arc::ptr_eq(&first, &second));
    assert!(!Arc::ptr_eq(&first, &client));
    assert_eq!(init_count.load(Ordering::SeqCst), 2, "concurrent callers share one reconnect");
    pool.close().await;
    srv.close();
}

/// ts: MCP Bot credential signatures ignore token refreshes and display fields but follow sign-in
#[tokio::test]
async fn mcp_bot_credential_signatures_ignore_token_refreshes_and_display_fields_but_follow_sign_in() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let server = json!({
        "id": "remote",
        "name": "Remote",
        "transport": "http",
        "url": "https://one.example/mcp",
        "enabled": true,
        "oauth": true
    });
    let credentials = InsightCredentials::new(&dir);
    let id = mcp_credential_id(&server);
    let session = |token: &str, grant: &str| {
        json!({
            "authorizationBinding": mcp_oauth_binding_for_server(&server).unwrap(),
            "clientInformation": { "client_id": "registered" },
            "grantId": grant,
            "tokens": { "access_token": token, "refresh_token": format!("{token}-refresh"), "token_type": "Bearer" }
        })
        .to_string()
    };
    let signature = async |change: Value| {
        let mut server = server.clone();
        server.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        mcp_credential_signature(&dir, &server).await.unwrap()
    };
    credentials.write(&id, &session("first", "sign-in-1")).await.unwrap();
    let signed = signature(json!({})).await;
    credentials.write(&id, &session("refreshed", "sign-in-1")).await.unwrap();
    assert_eq!(signature(json!({})).await, signed, "a token refresh keeps Bot grants");
    let renamed = signature(json!({ "name": "Renamed", "description": "Work tools" })).await;
    assert_eq!(renamed, signed, "renaming keeps Bot grants");
    let other_client = signature(json!({ "oauthClientId": "another-client" })).await;
    assert_ne!(other_client, signed, "a sign-in made with another client does not count");
    credentials.write(&id, &session("other-account", "sign-in-2")).await.unwrap();
    assert_ne!(signature(json!({})).await, signed, "a new sign-in is a new credential");
    credentials.delete(&id).await.unwrap();
    let signed_out = signature(json!({})).await;
    assert_ne!(signed_out, signed);
    let with_header = signature(json!({ "headers": { "authorization": "Bearer x" } })).await;
    assert_ne!(with_header, signed_out, "header values stay part of the connection");
}

/// ts: MCP shutdown during credential resolution starts no connection and sends nothing
#[tokio::test]
async fn mcp_shutdown_during_credential_resolution_starts_no_connection_and_sends_nothing() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let (srv, reqs) = http_mcp_server(vec![json!({ "name": "noop", "inputSchema": { "type": "object" } })]).await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let ent = Arc::clone(&entered);
    let rel = Arc::clone(&release);
    let pool = CliMcpPool::new(&dir).with_credential_read_hook(Arc::new(move |_| {
        let ent = Arc::clone(&ent);
        let rel = Arc::clone(&rel);
        Box::pin(async move {
            ent.notify_one();
            rel.notified().await;
        })
    }));
    let cfg = json!({
        "id": "gated",
        "name": "Gated",
        "transport": "http",
        "url": format!("{}/mcp", srv.base_url()),
        "enabled": true,
        "oauth": true
    });
    let pool_c = pool.clone();
    let cfg_c = cfg.clone();
    let connect_task = tokio::spawn(async move { pool_c.connection(&cfg_c).await });
    entered.notified().await;
    pool.close().await;
    release.notify_one();
    let res = connect_task.await.unwrap();
    assert!(res.is_err());
    assert_eq!(reqs.lock().unwrap().len(), 0);
    srv.close();
}

/// ts: MCP rejects an inventory whose pages are each in budget but whose total retained schemas are not
#[tokio::test]
async fn mcp_rejects_an_inventory_whose_pages_are_each_in_budget_but_whose_total_retained_schemas_are_not() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let big_desc = "x".repeat(400 * 1024);
    let srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
        let req: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
        let id = req.get("id").cloned().unwrap_or(json!(1));
        match req.get("method").and_then(Value::as_str).unwrap_or("") {
            "initialize" => (
                200,
                "application/json".into(),
                json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2024-11-05" } }).to_string(),
            ),
            "tools/list" => {
                let cursor = req.get("params").and_then(|p| p.get("cursor")).and_then(Value::as_str);
                let (idx, next) = match cursor {
                    None => (1, Some("p2")),
                    Some("p2") => (2, Some("p3")),
                    _ => (3, None),
                };
                let mut res = json!({
                    "tools": [{
                        "name": format!("huge_{idx}"),
                        "description": "big",
                        "inputSchema": { "type": "object", "properties": { "blob": { "type": "string", "description": big_desc } } }
                    }]
                });
                if let Some(nc) = next {
                    res["nextCursor"] = json!(nc);
                }
                (200, "application/json".into(), json!({ "jsonrpc": "2.0", "id": id, "result": res }).to_string())
            }
            _ => (200, "application/json".into(), json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string()),
        }
    })
    .await;
    let cfg = json!({
        "id": "overbudget",
        "name": "Overbudget",
        "transport": "http",
        "url": format!("{}/mcp", srv.base_url()),
        "enabled": true
    });
    let pool = CliMcpPool::new(&dir);
    let inspect_err = pool.inspect_tools(&cfg).await.expect_err("expected inspectTools schema budget error");
    assert!(
        inspect_err.to_lowercase().contains("budget")
            || inspect_err.to_lowercase().contains("size")
            || inspect_err.to_lowercase().contains("limit"),
        "{inspect_err}"
    );
    let Err(agent_err) = pool.agent_tools(&cfg).await else {
        panic!("expected agentTools schema budget error");
    };
    assert!(
        agent_err.to_lowercase().contains("budget")
            || agent_err.to_lowercase().contains("size")
            || agent_err.to_lowercase().contains("limit"),
        "{agent_err}"
    );
    pool.close().await;
    srv.close();
}

/// ts: MCP startup connects servers concurrently within one budget and reports each failure's cause
#[tokio::test]
async fn mcp_startup_connects_servers_concurrently_within_one_budget_and_reports_each_failures_cause() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let (fast_srv, _) =
        http_mcp_server(vec![json!({ "name": "fast_tool", "inputSchema": { "type": "object" } })]).await;
    let slow_script = write_stdio_mcp_script(&dir, "hang.mjs", "setInterval(() => {}, 10000);");
    let fail_script = write_stdio_mcp_script(&dir, "fail.mjs", "process.exit(1);");
    atomic_json(
        &dir.join("aiden-mcp.json"),
        &json!([
            { "id": "fast", "name": "Fast", "transport": "http", "url": format!("{}/mcp", fast_srv.base_url()), "enabled": true },
            { "id": "slow", "name": "Slow", "transport": "stdio", "command": "node", "args": [slow_script], "enabled": true },
            { "id": "broken", "name": "Broken", "transport": "stdio", "command": "node", "args": [fail_script], "enabled": true }
        ]),
    )
    .unwrap();
    let (pool, tools, stderr) = start_mcp_extension(&dir, 400).await;
    assert_eq!(tools.len(), 1);
    assert!(tools[0].name.contains("fast_tool"));
    assert!(stderr.contains("slow"));
    assert!(stderr.contains("broken"));
    pool.close().await;
    fast_srv.close();
}

/// ts: MCP remove and endpoint edits delete the server's stored credential
#[tokio::test]
async fn mcp_remove_and_endpoint_edits_delete_the_servers_stored_credential() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let f1 = write_json_arg(
        &dir,
        "svc-a.json",
        &json!({ "id": "svc", "name": "Svc", "transport": "http", "url": "https://a.example.test/mcp", "enabled": true }),
    );
    mcp_command(&dir, &["add".into(), f1]).await.unwrap();
    let saved = || read_json_value(&dir.join("aiden-mcp.json"), json!([])).unwrap()[0].clone();
    let cred_a = mcp_credential_id(&saved());
    let creds = InsightCredentials::new(&dir);
    creds.write(&cred_a, &json!({ "accessToken": "tok-a" }).to_string()).await.unwrap();
    assert!(creds.read(&cred_a).await.unwrap().is_some());

    // Editing endpoint URL deletes old credential:
    let f2 = write_json_arg(
        &dir,
        "svc-b.json",
        &json!({ "id": "svc", "name": "Svc", "transport": "http", "url": "https://b.example.test/mcp", "enabled": true }),
    );
    mcp_command(&dir, &["add".into(), f2]).await.unwrap();
    assert!(creds.read(&cred_a).await.unwrap().is_none());

    // Removing server deletes its current credential:
    let cred_b = mcp_credential_id(&saved());
    creds.write(&cred_b, &json!({ "accessToken": "tok-b" }).to_string()).await.unwrap();
    let _ignored = mcp_command(&dir, &["remove".into(), "svc".into()]).await.unwrap();
    assert!(creds.read(&cred_b).await.unwrap().is_none());
}

/// ts: retired SSE entries in aiden-mcp.json are dropped with their credentials, and the remaining servers load
#[tokio::test]
async fn retired_sse_entries_in_aiden_mcp_json_are_dropped_with_their_credentials_and_the_remaining_servers_load() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let hex = "ab".repeat(16);
    let secret_cred = format!("mcp-oauth-client-secret-{hex}");
    let sse_disabled = json!({ "id": "old-disabled", "name": "Old disabled", "enabled": false, "transport": "sse", "url": "https://old.example/sse" });
    let sse_oauth = json!({
        "id": "old-oauth",
        "name": "Old OAuth",
        "enabled": true,
        "transport": "sse",
        "url": "https://older.example/sse",
        "oauth": true,
        "oauthClientId": "client",
        "oauthClientSecret": format!("{MCP_FIELD_SECRET_PREFIX}{hex}")
    });
    let local_entry =
        json!({ "id": "local", "name": "Local", "enabled": true, "transport": "stdio", "command": "example" });
    let creds = InsightCredentials::new(&dir);
    creds
        .write(&mcp_credential_id(&sse_disabled), &json!({ "tokens": { "access_token": "tok-1" } }).to_string())
        .await
        .unwrap();
    creds
        .write(&mcp_credential_id(&sse_oauth), &json!({ "tokens": { "access_token": "tok-2" } }).to_string())
        .await
        .unwrap();
    creds.write(&secret_cred, "old-client-secret").await.unwrap();
    atomic_json(&dir.join("aiden-mcp.json"), &json!([sse_disabled, local_entry, sse_oauth])).unwrap();

    let pool = CliMcpPool::new(&dir);
    let pool_ids: Vec<String> = pool
        .list_servers()
        .await
        .unwrap()
        .iter()
        .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert_eq!(pool_ids, vec!["local"]);
    let persisted = read_json_value(&dir.join("aiden-mcp.json"), json!([])).unwrap();
    assert_eq!(persisted, json!([local_entry]), "the pruned list is persisted");
    assert!(creds.read(&mcp_credential_id(&sse_disabled)).await.unwrap().is_none());
    assert!(creds.read(&mcp_credential_id(&sse_oauth)).await.unwrap().is_none());
    assert!(creds.read(&secret_cred).await.unwrap().is_none(), "the retired client secret is removed");
    let listed = mcp_command(&dir, &["list".into()]).await.unwrap();
    let arr = listed.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0].get("id").and_then(Value::as_str), Some("local"));
    let _ = mcp_command(&dir, &["remove".into(), "local".into()]).await.unwrap();
    assert_eq!(mcp_command(&dir, &["list".into()]).await.unwrap(), json!([]));
    pool.close().await;
}

/// ts: retired SSE entries in a legacy mcp.json migrate away with their credentials
#[tokio::test]
async fn retired_sse_entries_in_a_legacy_mcp_json_migrate_away_with_their_credentials() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let hex = "cd".repeat(16);
    let secret_cred = format!("mcp-oauth-client-secret-{hex}");
    let sse_disabled = json!({ "id": "old-disabled", "name": "Old disabled", "enabled": false, "transport": "sse", "url": "https://old.example/sse" });
    let sse_oauth = json!({
        "id": "old-oauth",
        "name": "Old OAuth",
        "enabled": true,
        "transport": "sse",
        "url": "https://older.example/sse",
        "oauth": true,
        "oauthClientId": "client",
        "oauthClientSecret": format!("{MCP_FIELD_SECRET_PREFIX}{hex}")
    });
    let local_entry =
        json!({ "id": "local", "name": "Local", "enabled": true, "transport": "stdio", "command": "example" });
    let creds = InsightCredentials::new(&dir);
    creds
        .write(&mcp_credential_id(&sse_disabled), &json!({ "tokens": { "access_token": "tok-1" } }).to_string())
        .await
        .unwrap();
    creds
        .write(&mcp_credential_id(&sse_oauth), &json!({ "tokens": { "access_token": "tok-2" } }).to_string())
        .await
        .unwrap();
    creds.write(&secret_cred, "old-client-secret").await.unwrap();
    atomic_json(&dir.join("mcp.json"), &json!([sse_disabled, local_entry, sse_oauth])).unwrap();

    let listed = mcp_command(&dir, &["list".into()]).await.unwrap();
    assert_eq!(listed, json!([local_entry]));
    assert_eq!(read_json_value(&dir.join("aiden-mcp.json"), json!([])).unwrap(), json!([local_entry]));
    assert!(!dir.join("mcp.json").exists(), "legacy mcp.json removed after migration");
    assert!(creds.read(&mcp_credential_id(&sse_disabled)).await.unwrap().is_none());
    assert!(creds.read(&mcp_credential_id(&sse_oauth)).await.unwrap().is_none());
    assert!(creds.read(&secret_cred).await.unwrap().is_none());
    let _ = mcp_command(&dir, &["remove".into(), "local".into()]).await.unwrap();
    assert_eq!(mcp_command(&dir, &["list".into()]).await.unwrap(), json!([]));
}

/// ts: a retired SSE entry whose credentials could not be deleted stays until a later read deletes them
#[tokio::test]
async fn a_retired_sse_entry_whose_credentials_could_not_be_deleted_stays_until_a_later_read_deletes_them() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let local_entry =
        json!({ "id": "local", "name": "Local", "enabled": false, "transport": "stdio", "command": "example" });
    let sse_entry =
        json!({ "id": "stuck-sse", "name": "Stuck", "transport": "sse", "url": "https://stuck.example.test/sse" });
    let sse_cred = mcp_credential_id(&sse_entry);
    let creds = InsightCredentials::new(&dir);
    creds.write(&sse_cred, &json!({ "accessToken": "stuck-tok" }).to_string()).await.unwrap();
    let initial = json!([local_entry, sse_entry]);
    atomic_json(&dir.join("aiden-mcp.json"), &initial).unwrap();

    // Replace `credentials/insights.json` with a directory so deletion fails for every user (including root):
    let cred_file = dir.join("credentials").join("insights.json");
    let held = dir.join("credentials").join("insights.json.held");
    fs::rename(&cred_file, &held).unwrap();
    fs::create_dir(&cred_file).unwrap();

    let (listed, warnings) = mcp_command_with_warnings(&dir, &["list".into()]).await.unwrap();
    let listed_ids: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
    assert_eq!(listed_ids, vec!["local"], "the remaining servers still load");
    assert!(
        warnings.iter().any(|w| w.contains("could not remove retired SSE MCP servers yet")),
        "expected retired-SSE warning, got: {warnings:?}"
    );
    let doc_before = read_json_value(&dir.join("aiden-mcp.json"), json!([])).unwrap();
    assert_eq!(doc_before, initial, "the entries wait for their cleanup");

    // An ordinary `add` in the meantime preserves the retired SSE entries too:
    let other_file = write_json_arg(
        &dir,
        "other.json",
        &json!({ "id": "other", "name": "Other", "enabled": false, "transport": "stdio", "command": "example" }),
    );
    let _ = mcp_command_with_warnings(&dir, &["add".into(), other_file]).await.unwrap();
    let after_add = read_json_value(&dir.join("aiden-mcp.json"), json!([])).unwrap();
    assert!(
        after_add.as_array().unwrap().iter().any(|v| v["transport"].as_str() == Some("sse")),
        "retired SSE entry must stay until credential cleanup succeeds: {after_add}"
    );

    // Restore the credential file; the next `list` cleans up both the retired SSE entry and its credential:
    fs::remove_dir_all(&cred_file).unwrap();
    fs::rename(&held, &cred_file).unwrap();
    let (listed_after, _) = mcp_command_with_warnings(&dir, &["list".into()]).await.unwrap();
    let ids_after: Vec<&str> = listed_after.as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
    assert_eq!(ids_after, vec!["local", "other"]);
    assert!(creds.read(&sse_cred).await.unwrap().is_none());
    let doc_after = read_json_value(&dir.join("aiden-mcp.json"), json!([])).unwrap();
    let persisted_ids: Vec<&str> = doc_after.as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
    assert_eq!(persisted_ids, vec!["local", "other"]);
}

/// ts: a remaining server that shares a retired entry's sign-in and client secret keeps them
#[tokio::test]
async fn a_remaining_server_that_shares_a_retired_entrys_sign_in_and_client_secret_keeps_them() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let shared_url = "https://shared.example.test/mcp";
    let secret_marker = format!("{MCP_FIELD_SECRET_PREFIX}0123456789abcdef0123456789abcdef");
    let retired = json!({
        "id": "old-sse",
        "name": "Old SSE",
        "transport": "sse",
        "url": shared_url,
        "oauthClientSecret": secret_marker
    });
    let remaining = json!({
        "id": "live-http",
        "name": "Live HTTP",
        "transport": "http",
        "url": shared_url,
        "oauthClientSecret": secret_marker
    });
    let cred_id = mcp_credential_id(&remaining);
    let creds = InsightCredentials::new(&dir);
    creds.write(&cred_id, &json!({ "accessToken": "shared-tok" }).to_string()).await.unwrap();
    creds
        .write(&aiden_server::serve_parity::mcp_and_oauth::client_secret_credential_id(&secret_marker), "top-secret")
        .await
        .unwrap();
    atomic_json(&dir.join("aiden-mcp.json"), &json!([retired, remaining.clone()])).unwrap();

    let _ignored = prune_retired_mcp_servers(&dir).await;
    let doc = read_json_value(&dir.join("aiden-mcp.json"), json!([])).unwrap();
    assert_eq!(doc.as_array().unwrap().len(), 1);
    assert!(creds.read(&cred_id).await.unwrap().is_some());
    assert_eq!(resolve_client_secret(&dir, &remaining).await.unwrap().as_deref(), Some("top-secret"));
}

/// ts: MCP migration skips a malformed native mcp.json with a warning and leaves it untouched
#[tokio::test]
async fn mcp_migration_skips_a_malformed_native_mcp_json_with_a_warning_and_leaves_it_untouched() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let bad_bytes = b"{ this is not valid json";
    fs::write(dir.join("mcp.json"), bad_bytes).unwrap();
    let (listed, warnings) = mcp_command_with_warnings(&dir, &["list".into()]).await.unwrap();
    assert!(listed.as_array().unwrap().is_empty());
    assert!(!warnings.is_empty());
    assert_eq!(fs::read(dir.join("mcp.json")).unwrap(), bad_bytes);
}

/// ts: MCP migration preserves exact legacy bytes privately and keeps native configurations separate
#[tokio::test]
async fn mcp_migration_preserves_exact_legacy_bytes_privately_and_keeps_native_configurations_separate() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let raw = "[\n  { \"id\": \"s1\", \"name\": \"S1\", \"transport\": \"http\", \"url\": \"https://s1.example.test/mcp\", \"enabled\": true }\n]\n";
    fs::write(dir.join("mcp.json"), raw).unwrap();
    let warnings = migrate_aiden_mcp_config(&dir).unwrap();
    assert!(warnings.is_empty());
    assert!(dir.join("aiden-mcp.json").exists());
    assert!(!dir.join("mcp.json").exists());
    assert_eq!(fs::read_to_string(dir.join("mcp.pre-pi-1.json")).unwrap(), raw);
    // Writing a separate native mcp.json afterwards keeps them separate:
    fs::write(dir.join("mcp.json"), r#"{"mcpServers":{"native":{"command":"echo"}}}"#).unwrap();
    let listed = mcp_command(&dir, &["list".into()]).await.unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert!(dir.join("mcp.json").exists());
}

/// ts: MCP migration recovers a completed copy and refuses conflicting or invalid records without deleting data
#[tokio::test]
async fn mcp_migration_recovers_a_completed_copy_and_refuses_conflicting_or_invalid_records_without_deleting_data() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let [legacy, destination] = ["mcp.json", "aiden-mcp.json"].map(|name| dir.join(name));
    let read = |file: &Path| read_json_value(file, Value::Null).unwrap();
    let server =
        |id: &str| json!({ "id": id, "name": "Old", "enabled": false, "transport": "stdio", "command": "example" });
    atomic_json(&legacy, &json!([server("old")])).unwrap();
    atomic_json(&destination, &json!([server("new")])).unwrap();
    let refused = migrate_aiden_mcp_config(&dir).unwrap_err();
    assert!(refused.contains("Reconcile them before continuing; neither file was changed."), "{refused}");
    assert_eq!((read(&legacy), read(&destination)), (json!([server("old")]), json!([server("new")])));
    assert!(!dir.join("mcp.pre-pi-1.json").exists());

    // A copy an interrupted migration left is finished.
    atomic_json(&destination, &json!([server("old")])).unwrap();
    migrate_aiden_mcp_config(&dir).unwrap();
    assert!(!legacy.exists());
    assert_eq!(read(&destination), json!([server("old")]));

    atomic_json(&legacy, &json!([{ "id": "invalid" }])).unwrap();
    let invalid = migrate_aiden_mcp_config(&dir).unwrap_err();
    assert!(invalid.contains("MCP server needs a non-empty name"), "{invalid}");
    assert_eq!(read(&legacy), json!([{ "id": "invalid" }]));
}

/// ts: MCP reads stay available while another process owns the Aiden MCP lease
#[tokio::test]
async fn mcp_reads_stay_available_while_another_process_owns_the_aiden_mcp_lease() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let kept = json!({ "id": "kept", "name": "Kept", "enabled": true, "transport": "stdio", "command": "example" });
    atomic_json(&dir.join("aiden-mcp.json"), &json!([kept])).unwrap();
    let mut lease = acquire_lease(&dir.join("aiden-mcp.json"), None).unwrap();

    // Reads stay available while lease is held, whether `mcp.json` is absent or holds native config:
    let native = json!({ "mcpServers": { "native": { "command": "native" } } });
    for legacy in [None, Some(&native)] {
        if let Some(doc) = legacy {
            atomic_json(&dir.join("mcp.json"), doc).unwrap();
        }
        migrate_aiden_mcp_config(&dir).unwrap();
        let listed = mcp_command(&dir, &["list".into()]).await.unwrap();
        let ids: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
        assert_eq!(ids, vec!["kept"]);
    }
    assert_eq!(read_json_value(&dir.join("mcp.json"), json!({})).unwrap(), native);

    // Writers and pending legacy array migrations still respect the lease owner:
    let remove_err = mcp_command(&dir, &["remove".into(), "kept".into()]).await.unwrap_err();
    assert!(remove_err.contains("Another Aiden process"), "{remove_err}");
    atomic_json(&dir.join("mcp.json"), &json!([kept])).unwrap();
    let mig_err = migrate_aiden_mcp_config(&dir).unwrap_err();
    assert!(mig_err.contains("Another Aiden process"), "{mig_err}");
    assert!(dir.join("mcp.json").exists());

    // Once the lease is released, pending migration completes cleanly:
    lease.release();
    migrate_aiden_mcp_config(&dir).unwrap();
    assert!(!dir.join("mcp.json").exists());
}

/// ts: CLI custom MCP OAuth uses ${oidc ? "OIDC discovery" : "configured metadata"} and enforces callback issuers
#[tokio::test]
async fn cli_custom_mcp_oauth_uses_oidc_or_configured_metadata_and_enforces_callback_issuers() {
    for oidc in [false, true] {
        let _tmp = temp_dir();
        let dir = _tmp.path().to_path_buf();
        let issuer_holder = Arc::new(Mutex::new(String::new()));
        let seen_requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_regs = Arc::new(Mutex::new(Vec::<Value>::new()));
        let token_calls = Arc::new(AtomicUsize::new(0));
        let ih = Arc::clone(&issuer_holder);
        let reqs_c = Arc::clone(&seen_requests);
        let sr = Arc::clone(&seen_regs);
        let tc = Arc::clone(&token_calls);
        let srv = LoopbackServer::start_sync(move |method, path, _h, body| {
            reqs_c.lock().unwrap().push(path.clone());
            let iss = ih.lock().unwrap().clone();
            if oidc && path.contains("oauth-authorization-server") {
                return (404, "application/json".into(), "{}".into());
            }
            if method == "GET" && (path == "/metadata" || (oidc && path.contains("openid-configuration"))) {
                let mut doc = json!({
                    "issuer": iss,
                    "authorization_endpoint": format!("{iss}/authorize"),
                    "token_endpoint": format!("{iss}/token"),
                    "registration_endpoint": format!("{iss}/register"),
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                    "authorization_response_iss_parameter_supported": true
                });
                if oidc {
                    doc["jwks_uri"] = json!(format!("{iss}/jwks"));
                    doc["subject_types_supported"] = json!(["public"]);
                    doc["id_token_signing_alg_values_supported"] = json!(["RS256"]);
                }
                return (200, "application/json".into(), doc.to_string());
            }
            if path.contains("oauth-protected-resource") {
                return (
                    200,
                    "application/json".into(),
                    json!({
                        "resource": format!("{iss}/mcp"),
                        "authorization_servers": [if oidc { iss } else { format!("{iss}/wrong") }]
                    })
                    .to_string(),
                );
            }
            if method == "POST" && path == "/register" {
                let parsed: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                sr.lock().unwrap().push(parsed);
                return (201, "application/json".into(), json!({ "client_id": "registered" }).to_string());
            }
            if method == "POST" && path == "/token" {
                tc.fetch_add(1, Ordering::SeqCst);
                assert!(body.contains("code=accepted"), "unexpected token exchange body: {body}");
                return (
                    200,
                    "application/json".into(),
                    json!({ "access_token": "new-token", "token_type": "Bearer", "expires_in": 3600 }).to_string(),
                );
            }
            (404, "application/json".into(), json!({ "error": "not_found" }).to_string())
        })
        .await;
        *issuer_holder.lock().unwrap() = srv.base_url().clone();

        let mut server_cfg = json!({
            "id": "metadata",
            "name": "Metadata",
            "transport": "http",
            "url": format!("{}/mcp", srv.base_url()),
            "enabled": true,
            "oauth": true,
            "description": "Documents"
        });
        if !oidc {
            server_cfg["authServerMetadataUrl"] = json!(format!("{}/metadata", srv.base_url()));
        }
        let cfg_file = write_json_arg(&dir, "remote.json", &server_cfg);
        let _ = mcp_command(&dir, &["add".into(), cfg_file]).await.unwrap();

        // Single login flow (matching TS parity.test.mjs:2408-2425):
        // 1. Missing `iss` -> 400 and 0 token calls
        // 2. Wrong `iss` -> 400 and 0 token calls
        // 3. Valid `iss` -> 200 and completes token exchange
        let expected_iss = srv.base_url().clone();
        let tc_cb = Arc::clone(&token_calls);
        let cb_results = Arc::new(Mutex::new(Vec::<(u16, usize)>::new()));
        let cb_results_c = Arc::clone(&cb_results);
        let cb_done = Arc::new(Notify::new());
        let cb_done_c = Arc::clone(&cb_done);
        let ok = mcp_login(
            &dir,
            &server_cfg,
            McpLoginOptions {
                open_browser: Some(Arc::new(move |auth_url| {
                    let expected_iss = expected_iss.clone();
                    let tc_cb = Arc::clone(&tc_cb);
                    let cb_results_c = Arc::clone(&cb_results_c);
                    let cb_done_c = Arc::clone(&cb_done_c);
                    tokio::spawn(async move {
                        let parsed = url::Url::parse(&auth_url).unwrap();
                        let mut redirect = String::new();
                        let mut state = String::new();
                        for (k, v) in parsed.query_pairs() {
                            if k == "redirect_uri" {
                                redirect = v.into_owned();
                            } else if k == "state" {
                                state = v.into_owned();
                            }
                        }
                        let (st_missing, _) =
                            http_get(&format!("{redirect}?code=accepted&state={state}"), None).await.unwrap();
                        cb_results_c.lock().unwrap().push((st_missing, tc_cb.load(Ordering::SeqCst)));

                        let (st_wrong, _) =
                            http_get(&format!("{redirect}?code=accepted&state={state}&iss={expected_iss}/wrong"), None)
                                .await
                                .unwrap();
                        cb_results_c.lock().unwrap().push((st_wrong, tc_cb.load(Ordering::SeqCst)));

                        let (st_ok, _) =
                            http_get(&format!("{redirect}?code=accepted&state={state}&iss={expected_iss}"), None)
                                .await
                                .unwrap();
                        cb_results_c.lock().unwrap().push((st_ok, tc_cb.load(Ordering::SeqCst)));
                        cb_done_c.notify_one();
                    });
                })),
                loopback: Some(random_loopback()),
            },
        )
        .await
        .unwrap();
        cb_done.notified().await;
        assert_eq!(ok.get("authorized").and_then(Value::as_bool), Some(true));
        let results = cb_results.lock().unwrap().clone();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0], (400, 0), "advertised issuer support requires iss before token exchange");
        assert_eq!(results[1], (400, 0), "wrong iss must return 400 without token exchange");
        assert_eq!(results[2].0, 200);
        assert_eq!(token_calls.load(Ordering::SeqCst), 1);

        {
            let regs = seen_regs.lock().unwrap();
            assert!(!regs.is_empty());
            assert_eq!(regs[0]["client_name"], "Aiden Agent");

            let reqs = seen_requests.lock().unwrap();
            assert_eq!(reqs.iter().filter(|p| p.as_str() == "/metadata").count(), usize::from(!oidc));
            assert_eq!(reqs.iter().any(|p| p.contains("openid-configuration")), oidc);
            assert!(reqs.iter().all(|p| !p.contains("wrong")), "configured metadata must never hit /wrong: {reqs:?}");
        }

        let listed = mcp_command(&dir, &["list".into()]).await.unwrap();
        let entry = &listed.as_array().unwrap()[0];
        if oidc {
            assert!(entry.get("authServerMetadataUrl").is_none());
        } else {
            assert_eq!(
                entry.get("authServerMetadataUrl").and_then(Value::as_str),
                Some(format!("{}/metadata", srv.base_url()).as_str())
            );
        }
        assert_eq!(entry.get("description").and_then(Value::as_str), Some("Documents"));
        srv.close();
    }
}

/// ts: aiden mcp login registers a fresh client on a random loopback port, and stored tokens connect and refresh without registering
#[tokio::test]
async fn aiden_mcp_login_registers_fresh_client_and_stored_tokens_connect_and_refresh_without_registering() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let oauth = FakeOAuthServer::start(FakeOAuthOptions {
        issue_secret: true,
        require_secret: true,
        ..FakeOAuthOptions::default()
    })
    .await;
    let server_cfg = json!({
        "id": "oauth-srv",
        "name": "OAuth Srv",
        "transport": "http",
        "url": oauth.mcp_url(),
        "enabled": true,
        "oauth": { "enabled": true }
    });
    let lb = cli_mcp_oauth_loopback(&server_cfg, None);
    assert_eq!(lb.port, 0);
    assert_ne!(lb.port, 41390);
    let observed_redirect_port = Arc::new(AtomicUsize::new(0));
    let orp = Arc::clone(&observed_redirect_port);
    let _ignored = mcp_login(
        &dir,
        &server_cfg,
        McpLoginOptions {
            open_browser: Some(Arc::new(move |auth_url| {
                let orp = Arc::clone(&orp);
                tokio::spawn(async move {
                    if let Ok(parsed) = url::Url::parse(&auth_url) {
                        for (k, v) in parsed.query_pairs() {
                            if k == "redirect_uri"
                                && let Ok(ru) = url::Url::parse(&v)
                                && let Some(p) = ru.port()
                            {
                                orp.store(p as usize, Ordering::SeqCst);
                            }
                        }
                    }
                    follow_oauth_authorize(auth_url).await;
                });
            })),
            loopback: Some(random_loopback()),
        },
    )
    .await
    .unwrap();
    let actual_port = observed_redirect_port.load(Ordering::SeqCst);
    assert!(actual_port > 0 && actual_port != 41390, "expected random port != 41390, got {actual_port}");
    assert_eq!(oauth.seen().registrations.len(), 1);
    // Stored credentials MUST be encrypted on disk (plaintext access token never appears).
    let raw_insights = fs::read_to_string(dir.join("credentials/insights.json")).unwrap();
    assert!(!raw_insights.contains(&oauth.current_access_token()));

    // Connect using stored token:
    let pool = CliMcpPool::new(&dir);
    let tools = pool.agent_tools(&server_cfg).await.unwrap();
    assert!(!tools.is_empty());

    // Expire access token and reconnect — refreshes with confidential client_secret without re-registering:
    oauth.expire_access_token();
    let pool2 = CliMcpPool::new(&dir);
    let tools2 = pool2.agent_tools(&server_cfg).await.unwrap();
    assert!(!tools2.is_empty());
    let seen = oauth.seen();
    assert_eq!(seen.registrations.len(), 1);
    assert_eq!(seen.refresh_count, 1);
    pool.close().await;
    pool2.close().await;
    oauth.stop();
}

/// ts: two aiden processes holding the same expired MCP token renew it once and both connect
#[tokio::test]
async fn two_aiden_processes_holding_the_same_expired_mcp_token_renew_it_once_and_both_connect() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let refresh_entered = Arc::new(Notify::new());
    let release_refresh = Arc::new(Notify::new());
    let re_c = Arc::clone(&refresh_entered);
    let rr_c = Arc::clone(&release_refresh);
    let oauth = FakeOAuthServer::start(FakeOAuthOptions {
        issue_secret: false,
        require_secret: false,
        before_refresh_response: Some(Arc::new(move || {
            let re_c = Arc::clone(&re_c);
            let rr_c = Arc::clone(&rr_c);
            Box::pin(async move {
                re_c.notify_one();
                let _ignored = tokio::time::timeout(Duration::from_millis(250), rr_c.notified()).await;
            })
        })),
        ..FakeOAuthOptions::default()
    })
    .await;
    let server_cfg = json!({
        "id": "shared-oauth",
        "name": "Shared OAuth",
        "transport": "http",
        "url": oauth.mcp_url(),
        "enabled": true,
        "oauth": { "enabled": true }
    });
    let _ignored = mcp_login(
        &dir,
        &server_cfg,
        McpLoginOptions {
            open_browser: Some(Arc::new(|auth_url| {
                tokio::spawn(follow_oauth_authorize(auth_url));
            })),
            loopback: Some(random_loopback()),
        },
    )
    .await
    .unwrap();
    oauth.expire_access_token();

    // Two independent pools both hit HTTP 401 on the expired token concurrently; the cross-process
    // flock refresh lock ensures ONLY ONE refresh request is sent and BOTH pools connect cleanly!
    let p1 = CliMcpPool::new(&dir);
    let p2 = CliMcpPool::new(&dir);
    let s1 = server_cfg.clone();
    let s2 = server_cfg.clone();
    let h1 = tokio::spawn(async move { p1.agent_tools(&s1).await });
    let h2 = tokio::spawn(async move { p2.agent_tools(&s2).await });
    // Wait until the first refresher hits `/token` while the second contends on the refresh lease.
    refresh_entered.notified().await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    release_refresh.notify_waiters();

    let r1 = h1.await.unwrap().unwrap();
    let r2 = h2.await.unwrap().unwrap();
    let names1: Vec<String> = r1.iter().map(|t| t.name.clone()).collect();
    let names2: Vec<String> = r2.iter().map(|t| t.name.clone()).collect();
    assert_eq!(names1, vec!["shared-oauth__ping"]);
    assert_eq!(names2, vec!["shared-oauth__ping"]);
    let seen = oauth.seen();
    assert_eq!(seen.refresh_count, 1, "expired token must be refreshed exactly once");
    assert!(seen.unauthorized_count >= 2, "both contenders must have seen the expired 401");

    // The sign-in is intact: a third client connects on the stored tokens without renewing:
    let p3 = CliMcpPool::new(&dir);
    let t3 = p3.inspect_tools(&server_cfg).await.unwrap();
    let names3: Vec<&str> = t3.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names3, vec!["ping"]);
    assert_eq!(oauth.seen().refresh_count, 1, "third client must reuse stored token without renewing");
    p3.close().await;
    oauth.stop();
}

/// rust-only: a browser opens connections it may never use. One of them, open before the redirect, does not
/// hold up the sign-in
#[tokio::test]
async fn a_connection_the_browser_never_uses_does_not_hold_up_a_sign_in() {
    let tmp = temp_dir();
    let oauth = FakeOAuthServer::start(FakeOAuthOptions {
        issue_secret: false,
        require_secret: false,
        ..FakeOAuthOptions::default()
    })
    .await;
    let server = json!({
        "id": "spare",
        "name": "Spare",
        "transport": "http",
        "url": oauth.mcp_url(),
        "enabled": true,
        "oauth": { "enabled": true }
    });
    let spare = Arc::new(Mutex::new(None));
    let held = Arc::clone(&spare);
    let options = McpLoginOptions {
        open_browser: Some(Arc::new(move |auth_url| {
            let auth = url::Url::parse(&auth_url).unwrap();
            let redirect = auth.query_pairs().find(|(name, _)| name == "redirect_uri").unwrap().1.into_owned();
            let port = url::Url::parse(&redirect).unwrap().port().unwrap();
            *held.lock().unwrap() = Some(std::net::TcpStream::connect(("127.0.0.1", port)).unwrap());
            tokio::spawn(follow_oauth_authorize(auth_url));
        })),
        loopback: Some(random_loopback()),
    };
    let signed_in = tokio::time::timeout(Duration::from_secs(20), mcp_login(tmp.path(), &server, options)).await;
    assert!(spare.lock().unwrap().is_some(), "the spare connection was open all along");
    signed_in.expect("the sign-in ends").expect("signed in");
    oauth.stop();
}

/// ts: a pre-registered OAuth client keeps its secret encrypted and signs in without registering
#[tokio::test]
async fn a_pre_registered_oauth_client_keeps_its_secret_encrypted_and_signs_in_without_registering() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let oauth = FakeOAuthServer::start(FakeOAuthOptions {
        issue_secret: false,
        require_secret: true,
        pre_registered_client_id: Some("pre-id".into()),
        pre_registered_client_secret: Some("pre-secret-xyz".into()),
        ..FakeOAuthOptions::default()
    })
    .await;
    let cfg_file = write_json_arg(
        &dir,
        "prereg.json",
        &json!({
            "id": "prereg",
            "name": "PreReg",
            "transport": "http",
            "url": oauth.mcp_url(),
            "enabled": true,
            "oauthClientId": "pre-id",
            "oauthClientSecret": "pre-secret-xyz",
            "oauth": true
        }),
    );
    let _added = mcp_command(&dir, &["add".into(), cfg_file]).await.unwrap();
    let config_raw = fs::read_to_string(dir.join("aiden-mcp.json")).unwrap();
    assert!(!config_raw.contains("pre-secret-xyz"));
    assert!(config_raw.contains(MCP_FIELD_SECRET_PREFIX));
    // Listing exposes `hasOAuthClientSecret: true` without leaking the secret:
    let listed = mcp_command(&dir, &["list".into()]).await.unwrap();
    assert_eq!(listed[0]["hasOAuthClientSecret"], true);
    assert!(!listed.to_string().contains("pre-secret-xyz"));
    // Verify `cli_mcp_oauth_loopback` across dynamic, pre-registered client, and client-metadata URL cases:
    assert_eq!(cli_mcp_oauth_loopback(&json!({ "id": "custom" }), None).port, 0);
    assert_eq!(cli_mcp_oauth_loopback(&json!({ "id": "pre", "oauthClientId": "pre-id" }), None).port, 41390);
    assert_eq!(cli_mcp_oauth_loopback(&json!({ "id": "cimd" }), Some("https://example.com/client.json")).port, 41390);

    let stored_list: Value = serde_json::from_str(&config_raw).unwrap();
    let stored_server = stored_list.as_array().unwrap()[0].clone();
    let secret_marker = stored_server["oauthClientSecret"].as_str().unwrap().to_owned();

    let login = mcp_login(
        &dir,
        &stored_server,
        McpLoginOptions {
            open_browser: Some(Arc::new(|auth_url| {
                tokio::spawn(follow_oauth_authorize(auth_url));
            })),
            loopback: Some(random_loopback()),
        },
    )
    .await
    .unwrap();
    assert_eq!(login.get("authorized").and_then(Value::as_bool), Some(true));
    assert_eq!(oauth.seen().registrations.len(), 0);

    // Removing the server deletes the encrypted client secret as well:
    let _ = mcp_command(&dir, &["remove".into(), "prereg".into()]).await.unwrap();
    let creds = InsightCredentials::new(&dir);
    let sec_id = aiden_server::serve_parity::mcp_and_oauth::client_secret_credential_id(&secret_marker);
    assert!(creds.read(&sec_id).await.unwrap().is_none());
    oauth.stop();
}

/// ts: a plaintext OAuth client secret in aiden-mcp.json is never listed or used
#[tokio::test]
async fn a_plaintext_oauth_client_secret_in_aiden_mcp_json_is_never_listed_or_used() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let srv = json!({
        "id": "plain",
        "name": "Plain",
        "transport": "http",
        "url": "https://plain.example.test/mcp",
        "oauthClientId": "cid",
        "oauthClientSecret": "raw-plaintext-secret"
    });
    atomic_json(&dir.join("aiden-mcp.json"), &json!([srv.clone()])).unwrap();

    let listed = mcp_command(&dir, &["list".into()]).await.unwrap();
    assert!(!serde_json::to_string(&listed).unwrap().contains("raw-plaintext-secret"));
    assert!(resolve_client_secret(&dir, &srv).await.is_err());
}

/// ts: MCP migration validates one snapshot and restores a native replacement without deleting it
#[test]
fn mcp_migration_validates_one_snapshot_and_restores_a_native_replacement_without_deleting_it() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let legacy = json!([{ "id": "orig", "name": "Orig", "transport": "http", "url": "https://orig.example.test/mcp", "enabled": true }]);
    atomic_json(&dir.join("mcp.json"), &legacy).unwrap();

    let dir_c = dir.clone();
    let res = migrate_aiden_mcp_config_with_hooks(
        &dir,
        move |server| {
            validate_mcp_server(server)?;
            // Simulate a concurrent native replacement written during validation:
            let _ignored = fs::write(dir_c.join("mcp.json"), r#"{"mcpServers":{"native_new":{"command":"echo"}}}"#);
            Ok(())
        },
        |src, dst| fs::rename(src, dst).map_err(|e| e.to_string()),
    );
    assert!(res.is_err());
    let remaining = fs::read_to_string(dir.join("mcp.json")).unwrap();
    assert!(remaining.contains("native_new"));
}

/// ts: MCP source claiming never removes a replacement published before or after the claim
#[test]
fn mcp_source_claiming_never_removes_a_replacement_published_before_or_after_the_claim() {
    for replace_before in [true, false] {
        let _tmp = temp_dir();
        let dir = _tmp.path().to_path_buf();
        let legacy = json!([{ "id": "orig", "name": "Orig", "transport": "http", "url": "https://orig.example.test/mcp", "enabled": true }]);
        atomic_json(&dir.join("mcp.json"), &legacy).unwrap();

        let dir_c = dir.clone();
        let replacement = if replace_before {
            r#"{"mcpServers":{"before_claim":{"command":"true"}}}"#
        } else {
            r#"{"mcpServers":{"after_claim":{"command":"true"}}}"#
        };
        let res = migrate_aiden_mcp_config_with_hooks(
            &dir,
            |server| validate_mcp_server(server).map(|_| ()),
            move |src, dst| {
                if replace_before {
                    let _ignored = fs::write(dir_c.join("mcp.json"), replacement);
                    fs::rename(src, dst).map_err(|e| e.to_string())
                } else {
                    fs::rename(src, dst).map_err(|e| e.to_string())?;
                    let _ignored = fs::write(dir_c.join("mcp.json"), replacement);
                    Ok(())
                }
            },
        );
        if replace_before {
            // Replacement written before claim stays intact on disk!
            let _ignored = res;
            assert!(fs::read_to_string(dir.join("mcp.json")).unwrap().contains("before_claim"));
        } else {
            res.unwrap();
            assert!(fs::read_to_string(dir.join("mcp.json")).unwrap().contains("after_claim"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }
}

/// ts: MCP migration retains writes through a source descriptor opened before retirement
#[test]
fn mcp_migration_retains_writes_through_a_source_descriptor_opened_before_retirement() {
    use std::io::Write as _;
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let legacy = json!([{ "id": "fd1", "name": "FD1", "transport": "http", "url": "https://fd1.example.test/mcp", "enabled": true }]);
    atomic_json(&dir.join("mcp.json"), &legacy).unwrap();

    let mut open_fd = fs::OpenOptions::new().append(true).open(dir.join("mcp.json")).unwrap();
    let _ignored = migrate_aiden_mcp_config(&dir).unwrap();
    open_fd.write_all(b"\n").unwrap();
    drop(open_fd);
    assert!(dir.join("aiden-mcp.json").exists());
}

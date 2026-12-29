//! A tiny newline-framed MCP stdio server used by the parity tests
//! (`main/services/mcp-stdio-transport.test.ts`): it answers `initialize`, records its
//! environment and the PID of the grandchild it starts, and can exit on its own.

use std::io::{BufRead, Write};
use std::process::{Command, Stdio};

use aiden_core::EnvSnapshot;
use aiden_core::spawn_lock::SpawnLocked as _;
use serde_json::{Value, json};

fn var(environment: &EnvSnapshot, name: &str) -> Option<String> {
    environment.get(name).map(str::to_owned)
}

fn write_report(path: &str, report: Value) {
    std::fs::write(path, report.to_string()).ok();
}

/// `--apps <file>`: a connector with an MCP App. `show_board` shows it, `list_cards` only reads, and
/// `move_card` changes something and is for the app alone. Every call it runs is a line in `<file>`.
fn app_connector_reply(method: &str, message: &Value, calls: &str) -> Option<Value> {
    let params = |name: &str| message["params"][name].as_str().unwrap_or_default();
    Some(match method {
        "resources/read" => json!({ "contents": [{
            "uri": params("uri"),
            "mimeType": "text/html;profile=mcp-app",
            "text": "<!doctype html><html><head><title>Board</title></head><body>Board</body></html>",
            "_meta": { "ui": { "csp": { "connectDomains": ["https://api.example.org"] } } },
        }] }),
        "tools/list" => {
            let schema = json!({ "type": "object", "properties": { "card": { "type": "string" } } });
            json!({ "tools": [
                {
                    "name": "show_board", "title": "Board", "inputSchema": schema,
                    "annotations": { "readOnlyHint": true },
                    "_meta": { "ui": { "resourceUri": "ui://fixture/board" } },
                },
                { "name": "list_cards", "inputSchema": schema, "annotations": { "readOnlyHint": true } },
                {
                    "name": "move_card", "title": "Move card", "inputSchema": schema,
                    "_meta": { "ui": { "visibility": ["app"] } },
                },
            ] })
        }
        "tools/call" => {
            let line = format!("{} {}\n", params("name"), message["params"]["arguments"]);
            let file = std::fs::OpenOptions::new().create(true).append(true).open(calls);
            file.and_then(|mut file| file.write_all(line.as_bytes())).ok();
            json!({ "content": [{ "type": "text", "text": format!("{} done", params("name")) }] })
        }
        _ => return None,
    })
}

fn main() {
    let environment = EnvSnapshot::capture_all();
    let mode = var(&environment, "AIDEN_MCP_STDIO_FIXTURE").unwrap_or_else(|| "tool".to_owned());
    let mut grandchild: Option<u32> = None;
    if mode != "plain" {
        let stubborn = var(&environment, "STUBBORN_READY").is_some();
        let script = if stubborn {
            "trap '' TERM; i=0; while [ $i -lt 300 ]; do sleep 1; i=$((i+1)); done"
        } else {
            "sleep 300"
        };
        let stdout = if var(&environment, "HOLD_PIPES").is_some() { Stdio::inherit() } else { Stdio::null() };
        if let Ok(child) = Command::new("sh").arg("-c").arg(script).stdin(Stdio::null()).stdout(stdout).spawn_locked() {
            grandchild = Some(child.id());
        }
        if stubborn && let Some(path) = var(&environment, "STUBBORN_READY") {
            std::fs::write(path, b"").ok();
        }
    }
    let mut escaped: Option<u32> = None;
    if mode == "escaped" {
        let mut command = Command::new("sh");
        command.arg("-c").arg("sleep 300").stdin(Stdio::null()).stdout(Stdio::inherit()).stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        if let Ok(child) = command.spawn_locked() {
            escaped = Some(child.id());
        }
    }
    if let Some(path) = var(&environment, "REPORT_FILE") {
        write_report(
            &path,
            json!({
                "grandchild": grandchild,
                "escaped": escaped,
                "inherited": var(&environment, "AIDEN_STDIO_INHERITED_MARKER"),
                "declared": var(&environment, "DECLARED_SETTING"),
                "hasPath": var(&environment, "PATH").is_some(),
                "envNames": environment.iter().map(|(name, _)| name).collect::<Vec<_>>(),
            }),
        );
    }
    if let Some(ms) = var(&environment, "AIDEN_MCP_STDIO_EXIT_MS")
        && let Ok(ms) = ms.parse::<u64>()
    {
        let (_sender, receiver) = std::sync::mpsc::channel::<()>();
        receiver.recv_timeout(std::time::Duration::from_millis(ms)).ok();
        std::process::exit(0);
    }
    let reply_length: usize =
        var(&environment, "AIDEN_MCP_MAX_REPLY").and_then(|value| value.parse().ok()).unwrap_or(0);
    let pushes = std::env::args().any(|arg| arg == "--push");
    let app_calls = std::env::args().skip_while(|arg| arg != "--apps").nth(1);
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        let method = message.get("method").and_then(Value::as_str).unwrap_or_default();
        if method == "notifications/initialized" && var(&environment, "EXIT_WHEN_INITIALIZED").is_some() {
            std::process::exit(0);
        }
        let Some(id) = message.get("id").cloned() else { continue };
        if let Some(result) = app_calls.as_deref().and_then(|calls| app_connector_reply(method, &message, calls)) {
            writeln!(stdout, "{}", json!({ "jsonrpc": "2.0", "id": id, "result": result })).ok();
            stdout.flush().ok();
            continue;
        }
        let result = match method {
            "initialize" => {
                let protocol = message
                    .get("params")
                    .and_then(|params| params.get("protocolVersion"))
                    .and_then(Value::as_str)
                    .unwrap_or("2025-11-25");
                let mut result = json!({
                    "protocolVersion": protocol,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "fixture", "version": "1" },
                });
                // `--instructions <text>` / `--resources`: what a richer server declares (argv,
                // because a saved connector's environment values live in secure storage).
                let args: Vec<String> = std::env::args().skip(1).collect();
                let flag = |name: &str| args.iter().position(|arg| arg == name);
                if let Some(index) = flag("--instructions")
                    && let Some(instructions) = args.get(index + 1)
                {
                    result["instructions"] = json!(instructions);
                }
                if flag("--resources").is_some() || flag("--apps").is_some() {
                    result["capabilities"]["resources"] = json!({});
                }
                // `--push`: its note can be subscribed to, and each tool call changes it.
                if pushes {
                    result["capabilities"]["resources"] = json!({ "subscribe": true });
                }
                result
            }
            "resources/subscribe" if pushes => json!({}),
            "resources/unsubscribe" if pushes => json!({}),
            "resources/list" => json!({
                "resources": [{ "uri": "fixture://notes/today", "name": "today", "mimeType": "text/plain" }],
            }),
            "resources/templates/list" => json!({ "resourceTemplates": [] }),
            "resources/read" => {
                let uri = message
                    .get("params")
                    .and_then(|params| params.get("uri"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                json!({ "contents": [{ "uri": uri, "mimeType": "text/plain", "text": "fixture resource body" }] })
            }
            "tools/list" => json!({
                "tools": [{
                    "name": "echo",
                    "inputSchema": { "type": "object", "properties": { "text": { "type": "string" } } },
                    "outputSchema": { "type": "object", "required": ["echoed"], "properties": { "echoed": { "type": "string" } } },
                }],
            }),
            "tools/call" => {
                let text = message
                    .get("params")
                    .and_then(|params| params.get("arguments"))
                    .and_then(|arguments| arguments.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let text = if reply_length > 0 { "x".repeat(reply_length) } else { text.to_owned() };
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": { "echoed": text },
                })
            }
            _ => {
                writeln!(
                    stdout,
                    "{}",
                    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } })
                )
                .ok();
                stdout.flush().ok();
                continue;
            }
        };
        writeln!(stdout, "{}", json!({ "jsonrpc": "2.0", "id": id, "result": result })).ok();
        if pushes && method == "tools/call" {
            let changed = json!({ "uri": "fixture://notes/today" });
            let changed = json!({ "jsonrpc": "2.0", "method": "notifications/resources/updated", "params": changed });
            writeln!(stdout, "{changed}").ok();
        }
        stdout.flush().ok();
    }
}

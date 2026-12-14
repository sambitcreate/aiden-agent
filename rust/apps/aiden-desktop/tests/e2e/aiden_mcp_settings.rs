//! port-of: tests/e2e/aiden-mcp-settings.spec.ts

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use aiden_e2e::{AppHarness, Options};
use aiden_feature_scheduled::mcp_apps_page::McpAppsPageHost;
use aiden_mcp_server::AidenMcpAccessLevel;
use serde_json::{Value, json};

fn mcp_call(url: &str, token: &str, method: &str, id: u64) -> Result<(u16, Value), String> {
    let stripped = url.strip_prefix("http://127.0.0.1:").ok_or_else(|| format!("unexpected url: {url}"))?;
    let (port_str, path) = stripped.split_once('/').ok_or_else(|| format!("missing path: {url}"))?;
    let port: u16 = port_str.parse().map_err(|_| format!("bad port: {port_str}"))?;
    let params = if method == "initialize" {
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "e2e", "version": "1" } })
    } else {
        json!({})
    };
    let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(15))).map_err(|e| e.to_string())?;
    let request = format!(
        "POST /{path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\nauthorization: Bearer {token}\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    drop(stream.read_to_end(&mut bytes));
    let text = String::from_utf8_lossy(&bytes).to_string();
    let (head, raw_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let decoded = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        raw_body.split("\r\n").skip(1).step_by(2).collect::<String>()
    } else {
        raw_body.to_owned()
    };
    let payload = decoded.lines().find_map(|line| line.strip_prefix("data: ")).unwrap_or(&decoded);
    let parsed = serde_json::from_str(payload).unwrap_or(Value::String(decoded.clone()));
    Ok((status, parsed))
}

/// ts: an app added in Settings connects with its copied token and is refused once revoked
#[test]
fn an_app_added_in_settings_connects_with_its_copied_token_and_is_refused_once_revoked() {
    let run = std::thread::Builder::new()
        .name("aiden-mcp-settings-e2e".to_owned())
        .stack_size(16 * 1024 * 1024)
        .spawn(run_aiden_mcp_settings_e2e)
        .expect("spawn e2e thread");
    if let Err(panic) = run.join() {
        std::panic::resume_unwind(panic);
    }
}

fn texts(app: &AppHarness) -> Vec<String> {
    app.h.elements().iter().filter(|e| !e.inert).filter_map(|e| e.text.clone().or_else(|| e.label.clone())).collect()
}

fn run_aiden_mcp_settings_e2e() {
    let _mcp_ports = aiden_e2e::hold_mcp_port_range();
    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_ANALYTICS", "0"));
    app.resize((1280.0, 800.0));
    app.finish_lm_studio_onboarding();

    // Navigate: Settings → Connections → Apps using Aiden.
    app.click_button("Settings");
    app.click_button("Connections");
    app.click_role("tab", "Apps using Aiden");
    app.pump();
    app.wait_until("Apps using Aiden off", |a| a.has_text("Let apps use Aiden") && a.has_text("Off"));

    // Turn on the MCP server.
    app.click_role("switch", "Let apps use Aiden");
    app.pump();
    app.wait_until("listening on port", |a| {
        a.state()
            .mcp_apps_page()
            .status
            .as_ref()
            .is_some_and(|s| s.running && s.url.as_deref().is_some_and(|u| u.starts_with("http://127.0.0.1:")))
    });
    let status = app.state().mcp_apps_page().status.clone().expect("status");
    let address = status.url.clone().expect("url");
    let port = status.port.expect("port");
    assert!(app.has_text(&format!("Listening on port {port}")));
    assert!(app.has_text(&address));

    // Add an app ("E2E Client", Read only default).
    app.h.click("aiden-mcp-add-app");
    app.pump();
    app.wait_until("Add an app dialog", |a| a.has_text("Add an app"));
    app.h.focus("aiden-mcp-add-name");
    app.type_text("E2E Client");
    assert_eq!(app.state().mcp_apps_page().add.as_ref().map(|d| d.access), Some(AidenMcpAccessLevel::Read));
    app.h.click("aiden-mcp-add-dialog-confirm");
    app.pump();

    app.wait_until("Connect E2E Client sheet", |a| a.has_text("Connect E2E Client"));
    let token = app.state().mcp_apps_page().issued.as_ref().expect("issued").credential.clone();
    assert_eq!(token.len(), 43);
    assert!(token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    assert!(
        texts(&app)
            .iter()
            .any(|t| t.starts_with("export AIDEN_MCP_TOKEN_E2E_CLIENT_") && t.ends_with(&format!("='{token}'")))
    );

    // Close the one-time credential dialog; token disappears.
    app.h.click("aiden-mcp-credential-dialog-cancel");
    app.pump();
    app.wait_until("Connect sheet closed", |a| !a.has_text("Connect E2E Client"));
    assert!(app.has_text("E2E Client"));
    assert!(texts(&app).iter().any(|t| t.contains("Not used yet")));
    assert!(!texts(&app).iter().any(|t| t.contains(&token)), "token must not linger after dialog closes");

    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        app.wait_for_toasts_to_clear();
        app.advance_clock(600);
        app.pump();
        drop(app.h.snap_to(std::path::Path::new(&dir).join("aiden-mcp-settings-light.png")));
        app.h.update(|s, _| {
            let mut cfg = s.appearance.clone();
            cfg.mode = aiden_theme::AppearanceMode::Dark;
            drop(aiden_feature_settings::SettingsHost::save_appearance(s, &cfg));
        });
        app.advance_clock(600);
        app.pump();
        drop(app.h.snap_to(std::path::Path::new(&dir).join("aiden-mcp-settings-dark.png")));
        app.h.update(|s, _| {
            let mut cfg = s.appearance.clone();
            cfg.mode = aiden_theme::AppearanceMode::Light;
            drop(aiden_feature_settings::SettingsHost::save_appearance(s, &cfg));
        });
        app.advance_clock(600);
        app.pump();
    }

    // The copied token works against the address Settings showed, with Read only access.
    let (init_status, _) = mcp_call(&address, &token, "initialize", 1).expect("initialize");
    assert_eq!(init_status, 200);
    let (tools_status, tools_body) = mcp_call(&address, &token, "tools/list", 2).expect("tools/list");
    assert_eq!(tools_status, 200);
    let names: Vec<String> = tools_body["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect();
    assert!(names.iter().any(|n| n == "aiden_chat_list"), "names: {names:?}");
    assert!(!names.iter().any(|n| n == "aiden_chat_start"), "read-only app must not get aiden_chat_start");

    // Revoke E2E Client through the confirmation dialog.
    app.click_role("button", "Revoke E2E Client");
    app.pump();
    app.wait_until("Revoke confirm dialog", |a| a.has_text("Revoke E2E Client?"));
    app.h.click("aiden-mcp-revoke-dialog-confirm");
    app.pump();
    app.wait_until("No apps yet", |a| a.has_text("No apps yet"));

    let (revoked_status, _) = mcp_call(&address, &token, "tools/list", 3).expect("revoked tools/list");
    assert_eq!(revoked_status, 401);

    // Turn off the server and confirm the loopback listener closes.
    app.click_role("switch", "Let apps use Aiden");
    app.pump();
    app.wait_until("Off state", |a| a.has_text("Off"));

    let mut closed = false;
    for _ in 0..30 {
        if mcp_call(&address, &token, "initialize", 4).is_err() {
            closed = true;
            break;
        }
        aiden_e2e::pause(Duration::from_millis(50));
    }
    assert!(closed, "MCP server listener should close once turned off");
}

//! End-to-end server test: an MCP stdio fixture server (`aiden-mcp-stdio-fixture`) never starts
//! at launch or listing, answers `mcp:status` on demand, and its `echo` tool reaches a real
//! server turn answered by the loopback fake provider.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use aiden_fake_provider::{E2E_ASSISTANT_RESPONSE, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};
use aiden_mcp::server::{McpServer, McpTransport};

use crate::core_flow::seed_chat;
use crate::support::{Profile, Served, text};

const API: &str = "/api/aiden/v1";

fn fixture_bin() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let profile_dir = exe
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "debug" || name == "release"))
        .expect("cargo profile dir");
    let candidate = profile_dir.join("aiden-mcp-stdio-fixture");
    // Always (re)build: a binary left from an older checkout would not answer the newer flags.
    let target_dir = profile_dir.parent().expect("target dir");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let status = Command::new("cargo")
        .arg("build")
        .arg("--locked")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("-p")
        .arg("aiden-mcp")
        .arg("--bin")
        .arg("aiden-mcp-stdio-fixture")
        .env("CARGO_TARGET_DIR", target_dir)
        .status()
        .expect("build aiden-mcp-stdio-fixture");
    assert!(status.success(), "cargo build aiden-mcp-stdio-fixture failed");
    assert!(candidate.is_file(), "expected fixture binary at {}", candidate.display());
    candidate
}

/// `aiden mcp add`: the CLI's own server list, `<agentDir>/aiden-mcp.json`.
fn configure_cli_mcp_server(profile: &Profile, server: &McpServer) {
    let path = profile.config_dir.join("aiden-mcp.json");
    std::fs::write(&path, format!("{}\n", aiden_json::to_string(&Value::Array(vec![server.to_value()])))).unwrap();
}

/// The desktop's Settings → Connectors list, which `aiden serve` never reads.
fn configure_desktop_mcp_server(profile: &Profile, server: &McpServer) {
    let path = profile.config_dir.join("config.json");
    let mut doc = aiden_json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    doc.as_object_mut().unwrap().insert("mcpServers", Value::Array(vec![server.to_value()]));
    std::fs::write(&path, format!("{}\n", aiden_json::to_string(&doc))).unwrap();
}

async fn pair_phone(served: &Served) -> String {
    let (_session, _qr, code) = served.host.begin_pairing(served.port()).unwrap();
    let sealed = served
        .client
        .send("POST", &format!("{API}/pairing/manual-bootstrap"), &[("content-type", "application/json")], Some(b"{}"))
        .await;
    assert_eq!(sealed.status, 200);
    let sealed: aiden_remote_crypto::ManualPairingBootstrap =
        serde_json::from_str(&aiden_json::to_string(&sealed.json())).unwrap();
    let opened = aiden_remote_crypto::open_manual_pairing_bootstrap(&sealed, &code).unwrap();
    let qr = aiden_json::parse(std::str::from_utf8(&opened).unwrap()).unwrap();
    let bootstrap = qr.get("bootstrap").unwrap();
    let exchange = json!({
        "secret": text(bootstrap, "secret").as_str(),
        "deviceName": "MCP Phone",
        "deviceType": "iphone",
        "clientVersion": "1.0",
    });
    let exchanged = served
        .client
        .send(
            "POST",
            &format!("{API}/pairing/exchange"),
            &[("content-type", "application/json")],
            Some(aiden_json::to_string(&exchange).as_bytes()),
        )
        .await;
    assert_eq!(exchanged.status, 200);
    text(&exchanged.json(), "credential")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_stdio_fixture_tool_reaches_server_turn_lazily() {
    let bin = fixture_bin();
    let provider = aiden_fake_provider::FakeProvider::start().unwrap();
    let profile = Profile::new(&provider.base_url());

    // "Always visible" (`exposure: direct`), as in the desktop's `mcp_turn`: a workspace chat runs
    // in the codemode lane, where an Auto server's tools are deferred behind codemode /
    // tool_search; a direct server's tool is declared to the provider at turn start.
    let server = McpServer {
        id: "mcp-fixture".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Stdio,
        command: Some(bin.to_string_lossy().into_owned()),
        args: Vec::new(),
        enabled: true,
        exposure: aiden_mcp::exposure::McpExposure::Direct,
        ..McpServer::default()
    };

    // `createCliMcpPool`: serve runs the servers `aiden mcp add` wrote to `aiden-mcp.json` (no
    // device launch approval), never the desktop's Connectors list in `config.json`.
    let desktop_only = McpServer { id: "desktop-only".to_owned(), name: "Desktop".to_owned(), ..server.clone() };
    configure_desktop_mcp_server(&profile, &desktop_only);
    configure_cli_mcp_server(&profile, &server);

    let mut served = Served::start_with(provider, profile, true).await;

    // Launching the host and listing configured servers must NEVER start the MCP process.
    let configured: Vec<String> = served.host.mcp.configured_servers().into_iter().map(|server| server.id).collect();
    assert_eq!(configured, vec!["mcp-fixture".to_owned()], "serve reads aiden-mcp.json only");
    assert!(served.host.mcp.live_statuses().is_empty(), "MCP server must not start at host launch or config listing");

    // Explicit `mcp:status` connects on demand and reports the fixture's `echo` tool.
    let status = served.host.mcp.status("mcp-fixture");
    assert!(status.connected, "expected connected status, got error={:?}", status.error);
    assert_eq!(status.tool_count, 1);
    assert_eq!(status.tools, vec!["echo".to_owned()]);
    assert_eq!(served.host.mcp.live_statuses().len(), 1);

    // Pair a client and run a real server turn where the fake provider calls `fixture__echo`.
    let chat_id = seed_chat(&served);
    let credential = pair_phone(&served).await;
    let mut arguments = Object::new();
    arguments.insert("text", Value::from("hello from server turn"));
    served
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Echo through MCP".to_owned(),
            calls: vec![ScriptedCall { name: "fixture__echo".to_owned(), arguments }],
            final_text: format!("{E2E_ASSISTANT_RESPONSE} [mcp ok]"),
        })
        .unwrap();

    let response = served
        .client
        .post(
            &format!("{API}/chats/{chat_id}/turns"),
            &credential,
            "idem-mcp-turn-00001",
            &json!({ "text": "Echo through MCP" }),
        )
        .await;
    assert_eq!(response.status, 202, "start turn failed: {}", String::from_utf8_lossy(&response.decoded()));
    let stream_id = text(&response.json(), "streamId");

    // Wait for the stream to finish.
    let mut final_state = String::new();
    for _ in 0..200 {
        let st = served.client.get(&format!("{API}/streams/{stream_id}"), &credential, &[]).await;
        assert_eq!(st.status, 200);
        let state = text(&st.json(), "state");
        if matches!(state.as_str(), "done" | "error" | "cancelled") {
            final_state = state;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(final_state, "done");

    // Verify the fake provider saw the declared MCP tool AND received its echoed result.
    let requests = served.provider.requests();
    assert!(requests.len() >= 2, "expected initial + post-tool provider request, got {}", requests.len());
    let first_tools: Vec<String> = requests[0]
        .body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("function").and_then(|f| f.get("name")).and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert!(
        first_tools.iter().any(|name| name == "fixture__echo"),
        "expected fixture__echo in declared tools, got {first_tools:?}"
    );
    // The system prompt carries the connected server's section once: the head composed with the
    // remote turn's runtime extensions must not also fold the section patch into its own text.
    let system_text: String = requests[0]
        .body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| matches!(message.get("role").and_then(Value::as_str), Some("system" | "developer")))
        .filter_map(|message| message.get("content").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        system_text.matches("<mcp_servers>").count(),
        1,
        "expected the mcp_servers section exactly once in the system prompt, got: {system_text}"
    );
    assert!(
        system_text.contains("- fixture: Fixture ("),
        "expected the connected fixture server in the mcp_servers section, got: {system_text}"
    );

    let second_body = aiden_json::to_string(&requests[1].body);
    assert!(
        second_body.contains("hello from server turn"),
        "expected MCP tool output in second provider request: {second_body}"
    );

    served.host.mcp.disconnect("mcp-fixture");
    served.stop().await;
}

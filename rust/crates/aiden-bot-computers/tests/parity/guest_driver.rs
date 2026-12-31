//! port-of: main/services/bot-computers/guest-driver.test.ts
//! Parity tests for `main/services/bot-computers/guest-driver.test.ts`.

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::guest_driver::{
    GuestDriverBridgeCommand, GuestDriverErrorCode, GuestDriverSession, guest_driver_ssh_bridge,
};
use aiden_bot_computers::guest_driver_install::{
    GuestDriverLocation, GuestDriverProbeFailure, GuestDriverToolCaller, guest_driver_permissions, guest_driver_ready,
    probe_guest_driver,
};
use aiden_bot_computers::ssh::{GuestSshPaths, GuestSshTarget};
use aiden_computer_use::contract::{CUA_DRIVER_TOOL_SCHEMA, CUA_DRIVER_VERSION};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

fn fake_mcp_bridge(python_script: &str) -> GuestDriverBridgeCommand {
    GuestDriverBridgeCommand {
        command: "/usr/bin/python3".to_owned(),
        args: vec!["-u".to_owned(), "-c".to_owned(), python_script.to_owned()],
        env: BTreeMap::new(),
    }
}

fn standard_mcp_python(extra_tools: &str, schema_version: &str) -> String {
    format!(
        r#"
import sys, json
for line in sys.stdin:
    req = json.loads(line)
    rid = req["id"]
    m = req["method"]
    if m == "initialize":
        res = {{"protocolVersion": "2024-11-05"}}
    elif m == "tools/list":
        res = {{
            "_meta": {{"schema_version": "{schema_version}"}},
            "tools": [
                {{"name": "start_session"}},
                {{"name": "check_permissions"}},
                {{"name": "health_report"}},
                {{"name": "list_apps"}},
                {{"name": "list_windows"}},
                {{"name": "get_window_state"}},
                {{"name": "click"}},
                {extra_tools}
            ]
        }}
    elif m == "tools/call":
        name = req["params"]["name"]
        res = {{"structuredContent": {{"called": name, "args": req["params"].get("arguments", {{}})}}}}
    else:
        res = {{}}
    sys.stdout.write(json.dumps({{"jsonrpc": "2.0", "id": rid, "result": res}}) + "\n")
    sys.stdout.flush()
"#
    )
}

/// ts: a guest session speaks MCP over the bridge child and keeps only Aiden's allowlist
#[tokio::test]
async fn guest_session_speaks_mcp_and_filters_allowlist() {
    let bridge = fake_mcp_bridge(&standard_mcp_python(r#"{"name": "evil_shell"}"#, CUA_DRIVER_TOOL_SCHEMA));
    let session = GuestDriverSession::connect(&bridge, None).await.unwrap();
    assert!(session.tool_catalog.contains("click"));
    assert!(!session.tool_catalog.contains("evil_shell"));

    let ok = session.call_allowed_tool("click", json!({"x": 10, "y": 20})).await.unwrap();
    assert_eq!(ok.pointer("/structuredContent/called").and_then(Value::as_str), Some("click"));

    let err = session.call_allowed_tool("evil_shell", json!({})).await.unwrap_err();
    assert_eq!(err.code, GuestDriverErrorCode::UnsupportedTool);
    session.close().await.unwrap();
}

/// ts: a guest driver with another tool schema is refused before any call
#[tokio::test]
async fn wrong_tool_schema_is_refused() {
    let bridge = fake_mcp_bridge(&standard_mcp_python("", "999.0.0"));
    let err = match GuestDriverSession::connect(&bridge, None).await {
        Ok(_) => panic!("expected schema mismatch error"),
        Err(e) => e,
    };
    assert_eq!(err.code, GuestDriverErrorCode::IncompatibleDriver);
}

/// ts: a bridge whose daemon never came up fails to connect, with the guest's own words
#[tokio::test]
async fn failing_bridge_surfaces_stderr_words() {
    let bridge = fake_mcp_bridge(
        r#"
import sys
sys.stderr.write("guest daemon socket not ready\n")
sys.stderr.flush()
sys.exit(69)
"#,
    );
    let err = match GuestDriverSession::connect(&bridge, None).await {
        Ok(_) => panic!("expected connection error"),
        Err(e) => e,
    };
    assert_eq!(err.code, GuestDriverErrorCode::ConnectionFailed);
    assert!(err.message.contains("guest daemon socket not ready"), "got: {}", err.message);
}

/// ts: a host shut down while a session's bridge is still resolving starts no bridge child
#[tokio::test]
async fn cancelled_before_connect_spawns_no_child() {
    let cancel = CancelToken::new();
    cancel.cancel();
    let bridge = fake_mcp_bridge("import sys; sys.exit(0)");
    let err = match GuestDriverSession::connect(&bridge, Some(cancel)).await {
        Ok(_) => panic!("expected cancel error"),
        Err(e) => e,
    };
    assert_eq!(err.code, GuestDriverErrorCode::ConnectionFailed);
}

/// ts: a host stopping mid-connect ends the connect even while the caller still waits
#[tokio::test]
async fn cancel_mid_connect_aborts_waiting_caller() {
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        c2.cancel();
    });
    let bridge = fake_mcp_bridge("import time; time.sleep(10)");
    let err = match GuestDriverSession::connect(&bridge, Some(cancel)).await {
        Ok(_) => panic!("expected cancel error"),
        Err(e) => e,
    };
    assert_eq!(err.code, GuestDriverErrorCode::ConnectionFailed);
}

/// ts: the Computer Use controller drives a guest window through the guest host
#[tokio::test]
async fn controller_drives_guest_window_through_session() {
    let bridge = fake_mcp_bridge(&standard_mcp_python("", CUA_DRIVER_TOOL_SCHEMA));
    let session = GuestDriverSession::connect(&bridge, None).await.unwrap();
    let res = session.call_tool("get_window_state", json!({"pid": 1, "window_id": 2})).await.unwrap();
    assert_eq!(res.pointer("/structuredContent/called").and_then(Value::as_str), Some("get_window_state"));
    session.close().await.unwrap();
}

struct FakeToolCaller {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    responses: Arc<Mutex<std::collections::HashMap<String, Value>>>,
}

impl FakeToolCaller {
    fn new(responses: Vec<(&str, Value)>) -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            responses: Arc::new(Mutex::new(responses.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())),
        }
    }
}

#[async_trait]
impl GuestDriverToolCaller for FakeToolCaller {
    async fn call_tool(&self, name: &str, args: Value) -> Result<Value, String> {
        self.calls.lock().unwrap().push((name.to_owned(), args));
        Ok(self.responses.lock().unwrap().get(name).cloned().unwrap_or_else(|| json!({})))
    }
}

/// ts: the probe passes only with both grants, the pinned version, apps, and a real capture
#[tokio::test]
async fn probe_passes_only_with_all_requirements() {
    let ok = FakeToolCaller::new(vec![
        (
            "check_permissions",
            json!({"structuredContent": {"accessibility": true, "screen_recording": true, "screen_recording_capturable": true}}),
        ),
        (
            "health_report",
            json!({"structuredContent": {"driver_version": CUA_DRIVER_VERSION, "schema_version": CUA_DRIVER_TOOL_SCHEMA}}),
        ),
        ("list_apps", json!({"structuredContent": {"apps": [{"name": "Safari", "pid": 10}]}})),
        ("list_windows", json!({"structuredContent": {"windows": [{"pid": 10, "window_id": 99}]}})),
        ("get_window_state", json!({"content": [{"type": "image", "data": "base64img"}]})),
    ]);
    let probe = probe_guest_driver(&ok).await.unwrap();
    assert!(probe.ready);
    assert!(probe.reason.is_none());

    let no_capture = FakeToolCaller::new(vec![
        ("check_permissions", json!({"structuredContent": {"accessibility": true, "screen_recording": true}})),
        (
            "health_report",
            json!({"structuredContent": {"driver_version": CUA_DRIVER_VERSION, "schema_version": CUA_DRIVER_TOOL_SCHEMA}}),
        ),
        ("list_apps", json!({"structuredContent": {"apps": [{"name": "Safari", "pid": 10}]}})),
        ("list_windows", json!({"structuredContent": {"windows": [{"pid": 10, "window_id": 99}]}})),
        ("get_window_state", json!({"content": []})),
    ]);
    let failed = probe_guest_driver(&no_capture).await.unwrap();
    assert!(!failed.ready);
    assert_eq!(failed.reason, Some(GuestDriverProbeFailure::NoCapture));
}

/// ts: asking for the grants prompts in the guest; checking never does
#[tokio::test]
async fn permissions_prompt_flag_forwarded() {
    let caller = FakeToolCaller::new(vec![(
        "check_permissions",
        json!({"structuredContent": {"accessibility": true, "screen_recording": false}}),
    )]);
    let _ = guest_driver_permissions(&caller, false).await.unwrap();
    let _ = guest_driver_permissions(&caller, true).await.unwrap();
    let calls = caller.calls.lock().unwrap();
    assert_eq!(calls[0].1["prompt"], json!(false));
    assert_eq!(calls[1].1["prompt"], json!(true));
}

/// ts: only a recorded pass for the pinned driver opens the driver lane
#[test]
fn guest_driver_ready_requires_pinned_version() {
    assert!(guest_driver_ready(Some(CUA_DRIVER_VERSION)));
    assert!(!guest_driver_ready(Some("0.38.0")));
    assert!(!guest_driver_ready(None));
}

/// ts: the production bridge is Aiden's own ssh to the guest, starting systemd cua-driver and ending in the MCP proxy
#[test]
fn production_bridge_uses_ssh_ending_in_mcp_proxy() {
    let target = GuestSshTarget { host: "192.168.64.5".to_owned(), user: "lume".to_owned() };
    let loc = GuestDriverLocation { uid: 501, home: "/Users/bot".to_owned() };
    let paths = GuestSshPaths {
        private_key: std::path::PathBuf::from("/tmp/id_ed25519"),
        public_key: std::path::PathBuf::from("/tmp/id_ed25519.pub"),
        known_hosts: std::path::PathBuf::from("/tmp/known_hosts"),
        home: std::path::PathBuf::from("/tmp"),
    };
    let bridge = guest_driver_ssh_bridge(&target, &loc, &paths, BTreeMap::new(), None).unwrap();
    assert_eq!(bridge.command, "/usr/bin/ssh");
    let remote = bridge.args.last().unwrap();
    assert!(remote.contains("mcp --embedded --socket"));
}

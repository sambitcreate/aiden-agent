//! `mcp-groups.json` while servers start, close and the daemon stops.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use aiden_mcp::rpc::Transport as _;
use aiden_mcp::transport::{McpStdioTransportOptions, StdioTransport};
use aiden_server::serve_lifetime::record_serve_mcp_groups;
use serde_json::{Value, json};

use crate::support::Sandbox;

/// Main #1119: a started server is on disk when `start` returns, stopping flushes what is live, and
/// nothing written later brings a released lease directory back.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_group_records_are_durable_at_start_and_fenced_after_stop() {
    let box_env = Sandbox::new("aiden-serve-life-");
    fs::create_dir_all(&box_env.lock).unwrap();
    fs::set_permissions(&box_env.lock, fs::Permissions::from_mode(0o700)).unwrap();
    let ledger = box_env.lock.join("mcp-groups.json");
    let recorded = |pgid: i32| -> Option<Value> {
        let file: Value = serde_json::from_str(&fs::read_to_string(&ledger).unwrap()).unwrap();
        file["groupRecords"].as_array().unwrap().iter().find(|r| r["pgid"] == json!(pgid)).cloned()
    };
    let server = || {
        StdioTransport::new(McpStdioTransportOptions {
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "read -r go".to_owned()],
            close_grace_ms: Some(300),
            ..McpStdioTransportOptions::default()
        })
    };
    let recording = record_serve_mcp_groups(&box_env.agent_dir);
    let transports = [server(), server(), server()];
    let started = tokio::join!(transports[0].start(), transports[1].start(), transports[2].start());
    for start in [started.0, started.1, started.2] {
        start.unwrap();
    }
    for transport in &transports {
        let record = recorded(transport.pid().unwrap()).expect("a started server is recorded");
        assert!(record["leaderStartId"].is_string(), "{record}");
    }

    transports[0].close().await.unwrap();
    assert_eq!(recorded(transports[0].pid().unwrap()), None, "a closed server leaves the file");

    // Whatever happened to the file, stopping writes the servers that are still live.
    fs::remove_file(&ledger).unwrap();
    tokio::task::spawn_blocking(move || recording.stop()).await.unwrap().unwrap();
    assert!(recorded(transports[1].pid().unwrap()).is_some());

    fs::remove_dir_all(&box_env.lock).unwrap();
    transports[1].close().await.unwrap();
    transports[2].close().await.unwrap();
    assert!(!box_env.lock.exists(), "a released lease directory is never recreated");
}

//! The person's MCP connectors in `aiden run` when they do not work.

use super::*;

/// rust-only: a connector that can't start and a list that can't be read are reported, and the run
/// goes on without them (packages/cli/src/mcp.ts:952, 973-977)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connectors_that_do_not_work_are_reported() {
    let sandbox = Sandbox::new(Vec::new());
    let file = sandbox.agent_dir.join("aiden-mcp.json");
    let gone =
        json!([{ "id": "gone", "name": "Gone", "enabled": true, "transport": "stdio", "command": "/no/such/tool" }]);
    atomic_json(&file, &gone).unwrap();
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    let [line] = &ended.stderr.lines().collect::<Vec<_>>()[..] else { panic!("one line: {}", ended.stderr) };
    assert!(line.starts_with("aiden: MCP gone unavailable ("), "{line}");
    assert!(line.ends_with("). Check its configuration or sign in."), "{line}");

    fs::write(&file, "{ not json").unwrap();
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert!(ended.stderr.contains("aiden: MCP servers unavailable ("), "{}", ended.stderr);
}

/// rust-only: a stop does not wait for a local connector that never answers, and none is left running
/// (mcp.ts:947: the pool closes with the session)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_takes_a_silent_local_connector_along() {
    let sandbox = Sandbox::new(Vec::new());
    let script = "trap '' TERM; echo $$ > pid; sleep 60";
    let silent = json!([{
        "id": "silent", "name": "Silent", "enabled": true, "transport": "stdio", "command": "/bin/sh", "args": ["-c", script],
        "cwd": sandbox.work.to_str().unwrap(),
    }]);
    atomic_json(&sandbox.agent_dir.join("aiden-mcp.json"), &silent).unwrap();
    let child = sandbox.start(&JSON).await;
    let server = sandbox.pid("the connector").await;
    let _cleanup = KillGroup(server);
    send(&child, Signal::TERM);
    let ended = tokio::time::timeout(CLOSES, finish(child)).await.expect("the run waits for no connector");
    assert_eq!((ended.code, ended.last()), (Some(143), cancelled(143)), "{}", ended.stderr);
    assert_eq!(ended.stderr, "");
    until(|| !alive(server), "the connector to be gone").await;
    sandbox.assert_nothing_left();
}

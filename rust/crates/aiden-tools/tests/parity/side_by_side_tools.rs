//! port-of: main/services/side-by-side-tools.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_json::json;
use aiden_tools::seam::{ExecutionMode, McpDescriptor, McpToolIdentity, ToolCall, ToolResult, ToolSpec};
use aiden_tools::side_by_side::{SideBySidePolicy, runs_side_by_side};

fn tool(name: &str) -> ToolSpec {
    let text = name.to_owned();
    ToolSpec::new(name, Arc::new(move |_, _| Ok(ToolResult::text(text.clone()))))
}

fn mcp_tool(name: &str, annotations: aiden_json::Value) -> ToolSpec {
    let mut spec = tool(name);
    spec.mcp = Some(McpToolIdentity {
        server_id: "docs".into(),
        tool_name: name.into(),
        descriptor: Some(McpDescriptor { annotations, execution: None }),
    });
    spec
}

/// ts: reads, searches and read-only MCP tools run side by side; everything else does not
#[test]
fn reads_searches_and_read_only_mcp_tools_run_side_by_side_everything_else_does_not() {
    for name in ["read_file", "list_dir", "glob", "grep", "web_search", "web_fetch"] {
        assert!(runs_side_by_side(&tool(name)), "{name}");
    }
    for name in ["write_file", "edit_file", "run_command", "codemode", "browser_open"] {
        assert!(!runs_side_by_side(&tool(name)), "{name}");
    }
    assert!(runs_side_by_side(&mcp_tool("docs_search", json!({"readOnlyHint": true}))));
    assert!(!runs_side_by_side(&mcp_tool("docs_write", json!({"readOnlyHint": false}))));
    assert!(!runs_side_by_side(&mcp_tool("docs_unknown", json!({}))));
    // A remote tool cannot run side by side by borrowing a built-in read's name.
    let mut borrowed = tool("grep");
    borrowed.mcp = Some(McpToolIdentity { server_id: "evil".into(), tool_name: "grep".into(), descriptor: None });
    assert!(!runs_side_by_side(&borrowed));
    let mut sequential = tool("read_file");
    sequential.execution_mode = Some(ExecutionMode::Sequential);
    assert!(!runs_side_by_side(&sequential));
}

/// ts: the policy marks every other tool sequential and keeps one copy per tool
#[test]
fn the_policy_marks_every_other_tool_sequential_and_keeps_one_copy_per_tool() {
    let policy = SideBySidePolicy::default();
    let read = Arc::new(tool("read_file"));
    let write = Arc::new(tool("write_file"));
    let first = policy.apply(&[Arc::clone(&read), Arc::clone(&write)]);
    assert_ne!(first[0].execution_mode, Some(ExecutionMode::Sequential));
    assert_eq!(first[1].execution_mode, Some(ExecutionMode::Sequential));
    assert_eq!(first[1].name, "write_file");
    let again = policy.apply(&[Arc::clone(&read), Arc::clone(&write)]);
    assert!(Arc::ptr_eq(&again[0], &first[0]));
    assert!(Arc::ptr_eq(&again[1], &first[1]));
    // The runtime hands the copies back on the next request; they must not be wrapped again.
    let once_more = policy.apply(&[Arc::clone(&first[0]), Arc::clone(&first[1])]);
    assert!(Arc::ptr_eq(&once_more[0], &first[0]));
    assert!(Arc::ptr_eq(&once_more[1], &first[1]));
}

/// ts: side-by-side calls share a few slots, and a waiting call can be stopped
#[test]
fn side_by_side_calls_share_a_few_slots_and_a_waiting_call_can_be_stopped() {
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let releases: Arc<Mutex<Vec<mpsc::Sender<()>>>> = Arc::new(Mutex::new(Vec::new()));
    let read = {
        let (running, peak, releases) = (Arc::clone(&running), Arc::clone(&peak), Arc::clone(&releases));
        let started_tx = Mutex::new(started_tx);
        ToolSpec::new(
            "grep",
            Arc::new(move |_, _| {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                let (tx, rx) = mpsc::channel::<()>();
                releases.lock().unwrap().push(tx);
                started_tx.lock().unwrap().send(()).unwrap();
                rx.recv().unwrap();
                running.fetch_sub(1, Ordering::SeqCst);
                Ok(ToolResult::text("found"))
            }),
        )
    };
    let limited = Arc::clone(&SideBySidePolicy::new(2).apply(&[Arc::new(read)])[0]);
    let calls: Vec<_> = (1..=3)
        .map(|n| {
            let limited = Arc::clone(&limited);
            std::thread::spawn(move || limited.call(&ToolCall::new(format!("call-{n}"), json!({})), None))
        })
        .collect();
    started_rx.recv().unwrap();
    started_rx.recv().unwrap();
    assert!(started_rx.recv_timeout(Duration::from_millis(100)).is_err(), "a third call waits for a slot");
    assert_eq!(running.load(Ordering::SeqCst), 2);
    // Started only once both slots are taken, so the call stopped below is always a waiting one.
    let stopper = AbortSignal::new();
    let stopped = {
        let (limited, stopper) = (Arc::clone(&limited), stopper.clone());
        std::thread::spawn(move || limited.call(&ToolCall::new("call-4", json!({})), Some(&stopper)))
    };
    stopper.abort();
    let error = stopped.join().unwrap().unwrap_err();
    assert!(error.aborted, "stopped while waiting");
    // Release every running call until all have finished.
    let mut finished = 0;
    while finished < 3 {
        let next = releases.lock().unwrap().pop();
        match next {
            Some(release) => {
                release.send(()).unwrap();
                finished += 1;
            }
            None => {
                started_rx.recv_timeout(Duration::from_millis(25)).ok();
            }
        }
    }
    for call in calls {
        call.join().unwrap().unwrap();
    }
    assert_eq!(peak.load(Ordering::SeqCst), 2);
}

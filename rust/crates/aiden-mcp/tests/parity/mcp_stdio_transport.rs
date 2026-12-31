//! port-of: main/services/mcp-stdio-transport.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use aiden_mcp::inventory::{
    McpToolCallParams, McpToolInventoryOptions, call_mcp_tool, create_mcp_tool_call_guard, guarded_mcp_tool_call,
    list_mcp_tool_inventory, list_mcp_tool_page,
};
use aiden_mcp::rpc::{CallOptions, McpClient, Transport as _};
use aiden_mcp::transport::{
    McpProcessGroupRecord, McpStdioTransportOptions, StdioTransport, watch_mcp_process_group_records,
    watch_mcp_process_groups,
};
use aiden_shared::redaction::{clear_secret_group, replace_secret_group};
use serde_json::Value as Json;

const FIXTURE: &str = env!("CARGO_BIN_EXE_aiden-mcp-stdio-fixture");

/// TS `alive`: signal 0 reaches it and it is not a zombie. TS reads the zombie state only on
/// Linux (`/proc/<pid>/stat`); a killed grandchild is reparented to launchd and stays a zombie
/// for a moment on macOS too, so the state is read from `ps` everywhere. A zombie runs nothing.
fn alive(pid: i64) -> bool {
    let Ok(pid) = i32::try_from(pid) else { return false };
    let Some(raw) = rustix::process::Pid::from_raw(pid) else { return false };
    if rustix::process::test_kill_process(raw).is_err() {
        return false;
    }
    match std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output() {
        Ok(output) if output.status.success() => !String::from_utf8_lossy(&output.stdout).trim_start().starts_with('Z'),
        // `ps -p` fails once the pid is gone.
        Ok(_) => false,
        Err(_) => true,
    }
}

struct Fixture {
    directory: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self { directory: tempfile::tempdir().expect("temp dir") }
    }

    fn report_file(&self) -> String {
        self.directory.path().join("report.json").to_string_lossy().into_owned()
    }

    fn read_report(&self) -> Json {
        let text = std::fs::read_to_string(self.report_file()).expect("report file");
        serde_json::from_str(&text).expect("report json")
    }

    fn transport(
        &self,
        mode: &str,
        environment: &[(&str, &str)],
        close_grace_ms: u64,
        max_buffer_size: Option<usize>,
    ) -> Arc<StdioTransport> {
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        env.insert("AIDEN_MCP_STDIO_FIXTURE".to_owned(), mode.to_owned());
        env.insert("REPORT_FILE".to_owned(), self.report_file());
        for (key, value) in environment {
            env.insert((*key).to_owned(), (*value).to_owned());
        }
        StdioTransport::new(McpStdioTransportOptions {
            command: FIXTURE.to_owned(),
            env,
            environment: aiden_core::EnvSnapshot::capture(aiden_mcp::transport::DEFAULT_INHERITED_ENV_VARS),
            close_grace_ms: Some(close_grace_ms),
            max_buffer_size,
            ..McpStdioTransportOptions::default()
        })
    }
}

async fn wait_for_file(path: &std::path::Path) {
    for _ in 0..500 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{} never appeared", path.display());
}

async fn wait_until(mut condition: impl FnMut() -> bool, attempts: usize) -> bool {
    for _ in 0..attempts {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    condition()
}

/// ts: stdio servers get only the safe default plus declared environment, and close ends their whole process tree
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdio_servers_get_only_the_safe_default_plus_declared_environment_and_close_ends_their_whole_process_tree() {
    let fixture = Fixture::new();
    let transport = fixture.transport("tool", &[("DECLARED_SETTING", "declared")], 500, None);
    let client = Arc::new(McpClient::new("stdio-regression", "1"));
    client.connect(transport.clone()).await.expect("connect");
    assert_eq!(
        client
            .server_info()
            .and_then(|info| info.get("name").cloned())
            .and_then(|name| name.as_str().map(str::to_owned)),
        Some("fixture".to_owned())
    );
    wait_for_file(std::path::Path::new(&fixture.report_file())).await;
    let report = fixture.read_report();
    assert_eq!(report.get("inherited"), Some(&Json::Null), "Aiden's own environment is not forwarded");
    assert_eq!(report.get("declared").and_then(Json::as_str), Some("declared"));
    assert_eq!(report.get("hasPath").and_then(Json::as_bool), Some(true), "PATH still resolves commands");
    // The child sees only the safe default set plus what the server declared.
    let mut allowed: Vec<String> = [
        "HOME",
        "LOGNAME",
        "PATH",
        "SHELL",
        "TERM",
        "USER",
        "DECLARED_SETTING",
        "REPORT_FILE",
        "AIDEN_MCP_STDIO_FIXTURE",
        "AIDEN_MCP_STDIO_EXIT_MS",
        "STUBBORN_READY",
        "EXIT_WHEN_INITIALIZED",
        "AIDEN_MCP_MAX_REPLY",
    ]
    .iter()
    .map(|name| (*name).to_owned())
    .collect();
    allowed.sort();
    let mut received: Vec<String> = report
        .get("envNames")
        .and_then(Json::as_array)
        .expect("environment names")
        .iter()
        .filter_map(Json::as_str)
        .map(str::to_owned)
        .collect();
    received.sort();
    for name in &received {
        assert!(allowed.contains(name), "Aiden's own environment is not forwarded: {name}");
    }
    assert!(received.iter().any(|name| name == "PATH"));
    assert!(received.iter().any(|name| name == "DECLARED_SETTING"));
    let grandchild = report.get("grandchild").and_then(Json::as_i64).expect("grandchild");
    assert!(alive(grandchild));
    client.close().await.expect("close");
    assert!(wait_until(|| !alive(grandchild), 100).await, "the grandchild left by the exited wrapper was terminated");
}

/// ts: a wrapper that exits on its own does not leave its server running after the transport closes
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrapper_that_exits_on_its_own_does_not_leave_its_server_running_after_the_transport_closes() {
    let fixture = Fixture::new();
    let transport = fixture.transport("tool", &[("EXIT_WHEN_INITIALIZED", "1")], 500, None);
    let client = Arc::new(McpClient::new("stdio-natural-exit", "1"));
    let closed = Arc::new(AtomicBool::new(false));
    let closed_sink = closed.clone();
    client.on_close(Arc::new(move || closed_sink.store(true, Ordering::SeqCst)));
    client.connect(transport.clone()).await.expect("connect");
    wait_for_file(std::path::Path::new(&fixture.report_file())).await;
    let report = fixture.read_report();
    let grandchild = report.get("grandchild").and_then(Json::as_i64).expect("grandchild");
    assert!(
        wait_until(|| closed.load(Ordering::SeqCst), 250).await,
        "the wrapper exited and the transport reported closure"
    );
    assert!(wait_until(|| !alive(grandchild), 150).await, "the server the wrapper left behind was terminated");
    client.close().await.expect("close");
}

/// Rust only: a close listener may dispose of itself, as a push subscription does. With the list
/// locked while the listeners ran, closing such a client never returned and the app hung on quit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_listener_may_remove_itself_while_the_client_closes() {
    let client = Arc::new(McpClient::new("self-removing-listener", "1"));
    let dispose = Arc::new(Mutex::new(None::<Box<dyn FnOnce() + Send>>));
    let (calls, own) = (Arc::new(Mutex::new(Vec::new())), dispose.clone());
    let seen = calls.clone();
    let remove = client.on_close_removable(Arc::new(move || {
        seen.lock().unwrap_or_else(PoisonError::into_inner).push("removable");
        if let Some(dispose) = own.lock().unwrap_or_else(PoisonError::into_inner).take() {
            dispose();
        }
    }));
    *dispose.lock().unwrap_or_else(PoisonError::into_inner) = Some(remove);
    let seen = calls.clone();
    client.on_close(Arc::new(move || seen.lock().unwrap_or_else(PoisonError::into_inner).push("next")));

    let (done, closed) = std::sync::mpsc::channel();
    let runtime = tokio::runtime::Handle::current();
    std::thread::spawn(move || done.send(runtime.block_on(client.close()).is_ok()));
    let closed = tokio::task::spawn_blocking(move || closed.recv_timeout(Duration::from_secs(10))).await.expect("join");
    assert_eq!(closed, Ok(true), "close returns");
    assert_eq!(*calls.lock().unwrap_or_else(PoisonError::into_inner), ["removable", "next"]);
}

/// ts: a closed transport means the whole group is gone, even a descendant that ignores SIGTERM
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_transport_means_the_whole_group_is_gone_even_a_descendant_that_ignores_sigterm() {
    let fixture = Fixture::new();
    let ready = fixture.directory.path().join("ready");
    let transport = fixture.transport("tool", &[("STUBBORN_READY", ready.to_str().expect("utf8"))], 200, None);
    let client = Arc::new(McpClient::new("stdio-stubborn", "1"));
    client.connect(transport.clone()).await.expect("connect");
    wait_for_file(std::path::Path::new(&fixture.report_file())).await;
    let report = fixture.read_report();
    let grandchild = report.get("grandchild").and_then(Json::as_i64).expect("grandchild");
    wait_for_file(&ready).await;

    let listed_while_alive = Arc::new(AtomicBool::new(true));
    let tracked = Arc::new(AtomicBool::new(false));
    let watcher_listed = listed_while_alive.clone();
    let watcher_tracked = tracked.clone();
    let groups = Arc::new(Mutex::new(Vec::<i32>::new()));
    let groups_sink = groups.clone();
    let watch = watch_mcp_process_groups(move |current| {
        let mut groups = groups_sink.lock().unwrap_or_else(PoisonError::into_inner);
        *groups = current.to_vec();
        if !current.is_empty() {
            watcher_tracked.store(true, Ordering::SeqCst);
        } else if watcher_tracked.load(Ordering::SeqCst) && alive(grandchild) {
            watcher_listed.store(false, Ordering::SeqCst);
        }
    });
    client.close().await.expect("close");
    assert!(!alive(grandchild), "close resolved with a descendant still running");
    assert!(listed_while_alive.load(Ordering::SeqCst), "a running group left the list a force-stop owner reads");
    drop(watch);
}

/// ts: watchMcpProcessGroupRecords captures surviving grandchild incarnation when a wrapper exits while pipes stay open
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watch_mcp_process_group_records_captures_surviving_grandchild_incarnation_when_a_wrapper_exits_while_pipes_stay_open()
 {
    let fixture = Fixture::new();
    let records: Arc<Mutex<Vec<McpProcessGroupRecord>>> = Arc::new(Mutex::new(Vec::new()));
    let records_sink = records.clone();
    let watch = watch_mcp_process_group_records(move |current| {
        *records_sink.lock().unwrap_or_else(PoisonError::into_inner) = current.to_vec();
    });
    // A wrapper that starts a grandchild holding its stdout and exits at once.
    let wrapper = fixture.transport("tool", &[("AIDEN_MCP_STDIO_EXIT_MS", "10"), ("HOLD_PIPES", "1")], 300, None);
    aiden_mcp::rpc::Transport::start(wrapper.as_ref()).await.expect("start");
    wait_for_file(std::path::Path::new(&fixture.report_file())).await;
    let report = fixture.read_report();
    let grandchild = report.get("grandchild").and_then(Json::as_i64).expect("grandchild");
    let pgid = wrapper.pid().expect("wrapper pid") as i64;
    assert!(
        wait_until(
            || {
                records.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|record| {
                    record.pgid as i64 == pgid
                        && record
                            .survivors
                            .iter()
                            .any(|survivor| survivor.pid as i64 == grandchild && !survivor.start_id.is_empty())
                })
            },
            200,
        )
        .await,
        "wrapper group record should still be tracked while grandchild holds pipes: {:?}",
        records.lock().unwrap_or_else(PoisonError::into_inner)
    );
    aiden_mcp::rpc::Transport::close(wrapper.as_ref()).await.expect("close");
    assert!(wait_until(|| !alive(grandchild), 150).await, "transport.close() must reap the surviving grandchild");
    drop(watch);
}

/// ts: registering a transport publishes its group synchronously before start awaits anything
/// Main #1119: the group is published before the leader is identified, then again with its start id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_started_group_is_published_before_its_leader_is_identified() {
    let fixture = Fixture::new();
    let seen: Arc<Mutex<Vec<McpProcessGroupRecord>>> = Arc::default();
    let sink = seen.clone();
    let watch = watch_mcp_process_group_records(move |current| {
        sink.lock().unwrap_or_else(PoisonError::into_inner).extend(current.iter().cloned());
    });
    let transport = fixture.transport("plain", &[], 300, None);
    aiden_mcp::rpc::Transport::start(transport.as_ref()).await.expect("start");
    let pgid = transport.pid().expect("spawned transport PID");
    let identified: Vec<bool> = seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|record| record.pgid == pgid)
        .map(|record| record.leader_start_id.is_some())
        .collect();
    assert_eq!(identified.first(), Some(&false), "{identified:?}");
    assert_eq!(identified.last(), Some(&true), "start resolves only once the leader is identified: {identified:?}");
    aiden_mcp::rpc::Transport::close(transport.as_ref()).await.expect("close");
    watch.stop();
}

/// ts: watchMcpProcessGroupRecords drops a wrapper PGID immediately when the leader exits with no proven survivors
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watch_mcp_process_group_records_drops_a_wrapper_pgid_immediately_when_the_leader_exits_with_no_proven_survivors()
 {
    let fixture = Fixture::new();
    let records: Arc<Mutex<Vec<McpProcessGroupRecord>>> = Arc::new(Mutex::new(Vec::new()));
    let records_sink = records.clone();
    let watch = watch_mcp_process_group_records(move |current| {
        *records_sink.lock().unwrap_or_else(PoisonError::into_inner) = current.to_vec();
    });
    let transport = StdioTransport::new(McpStdioTransportOptions {
        command: FIXTURE.to_owned(),
        env: BTreeMap::from([
            ("AIDEN_MCP_STDIO_FIXTURE".to_owned(), "plain".to_owned()),
            ("AIDEN_MCP_STDIO_EXIT_MS".to_owned(), "50".to_owned()),
        ]),
        environment: aiden_core::EnvSnapshot::capture(aiden_mcp::transport::DEFAULT_INHERITED_ENV_VARS),
        close_grace_ms: Some(300),
        ..McpStdioTransportOptions::default()
    });
    aiden_mcp::rpc::Transport::start(transport.as_ref()).await.expect("start");
    let group_pid = transport.pid().expect("spawned transport PID");
    assert!(
        records.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|record| record.pgid == group_pid),
        "live wrapper group {group_pid} should be tracked before exit"
    );
    assert!(
        wait_until(
            || !records.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|record| record.pgid == group_pid),
            200
        )
        .await,
        "dead wrapper group {group_pid} with no survivors must be removed immediately"
    );
    aiden_mcp::rpc::Transport::close(transport.as_ref()).await.expect("close");
    drop(watch);
    let _ = fixture;
}

/// ts: a group that survives close leaves the list once it is gone, so its ID is never signalled again
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_group_that_survives_close_leaves_the_list_once_it_is_gone_so_its_id_is_never_signalled_again() {
    let fixture = Fixture::new();
    let survives = Arc::new(AtomicBool::new(true));
    let survives_probe = survives.clone();
    let mut env = BTreeMap::new();
    env.insert("AIDEN_MCP_STDIO_FIXTURE".to_owned(), "tool".to_owned());
    env.insert("REPORT_FILE".to_owned(), fixture.report_file());
    let transport = StdioTransport::new(McpStdioTransportOptions {
        command: FIXTURE.to_owned(),
        env,
        environment: aiden_core::EnvSnapshot::capture(aiden_mcp::transport::DEFAULT_INHERITED_ENV_VARS),
        close_grace_ms: Some(100),
        custom_group_probe: true,
        group_still_runs: Some(Arc::new(move |_pid| {
            let survives = survives_probe.clone();
            Box::pin(async move { survives.load(Ordering::SeqCst) })
        })),
        ..McpStdioTransportOptions::default()
    });
    let client = Arc::new(McpClient::new("stdio-survivor", "1"));
    client.connect(transport.clone()).await.expect("connect");
    let latest: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
    let latest_sink = latest.clone();
    let watch = watch_mcp_process_groups(move |groups| {
        *latest_sink.lock().unwrap_or_else(PoisonError::into_inner) = groups.to_vec();
    });
    let pgid = transport.pid().expect("transport pid");
    let listed = latest.lock().unwrap_or_else(PoisonError::into_inner).contains(&pgid);
    assert!(listed);
    client.close().await.expect("close");
    assert!(
        latest.lock().unwrap_or_else(PoisonError::into_inner).contains(&pgid),
        "a survivor stays where a force-stop owner can find it"
    );
    survives.store(false, Ordering::SeqCst);
    assert!(wait_until(|| !latest.lock().unwrap_or_else(PoisonError::into_inner).contains(&pgid), 150).await);
    drop(watch);
}

/// ts: a stdio server's tools are listed and called end to end through the guarded inventory
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stdio_servers_tools_are_listed_and_called_end_to_end_through_the_guarded_inventory() {
    let fixture = Fixture::new();
    let transport = fixture.transport("tool", &[], 500, None);
    let client = Arc::new(McpClient::new("stdio-tools", "1"));
    client.connect(transport.clone()).await.expect("connect");
    let tools = list_mcp_tool_inventory(McpToolInventoryOptions {
        list_page: Arc::new({
            let client = client.clone();
            move |cursor, signal| {
                let client = client.clone();
                Box::pin(async move {
                    list_mcp_tool_page(
                        client.as_ref(),
                        cursor,
                        CallOptions { signal: Some(signal), ..CallOptions::default() },
                        None,
                        None,
                    )
                    .await
                })
            }
        }),
        signal: None,
        assert_current: Arc::new(|| Ok(())),
        limits: None,
    })
    .await
    .expect("inventory");
    assert_eq!(
        tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str)).collect::<Vec<_>>(),
        vec!["echo"]
    );
    let guard = create_mcp_tool_call_guard(&tools, None).expect("guard");
    let result = guarded_mcp_tool_call(
        &guard,
        client.as_ref(),
        McpToolCallParams { name: "echo".to_owned(), arguments: Some(aiden_json::json!({ "text": "hello" })) },
        Default::default(),
    )
    .await
    .expect("guarded call");
    assert_eq!(result.content[0].get("text").and_then(Value::as_str), Some("hello"));
    assert_eq!(result.structured_content, Some(aiden_json::json!({ "echoed": "hello" })));
    assert!(
        guarded_mcp_tool_call(
            &guard,
            client.as_ref(),
            McpToolCallParams { name: "missing".to_owned(), arguments: Some(aiden_json::json!({})) },
            Default::default(),
        )
        .await
        .unwrap_err()
        .message()
        .contains("no longer offered")
    );
    client.close().await.expect("close");
}

/// ts: close is bounded when a process outside the server's group holds its stdout
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_is_bounded_when_a_process_outside_the_servers_group_holds_its_stdout() {
    let fixture = Fixture::new();
    let transport = fixture.transport("escaped", &[], 300, None);
    let client = Arc::new(McpClient::new("stdio-escaped", "1"));
    client.connect(transport.clone()).await.expect("connect");
    wait_for_file(std::path::Path::new(&fixture.report_file())).await;
    let report = fixture.read_report();
    let escaped = report.get("escaped").and_then(Json::as_i64).expect("escaped");
    let started = tokio::time::Instant::now();
    client.close().await.expect("close");
    assert!(started.elapsed() < Duration::from_secs(5), "close settled after {:?}", started.elapsed());
    if alive(escaped) {
        let pid = rustix::process::Pid::from_raw(escaped as i32).unwrap();
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}

/// ts: an oversized stdio message fails the pending call at once instead of at its timeout
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oversized_stdio_message_fails_the_pending_call_at_once_instead_of_at_its_timeout() {
    let fixture = Fixture::new();
    let transport = fixture.transport("tool", &[("AIDEN_MCP_MAX_REPLY", "4096")], 300, Some(1024));
    let client = Arc::new(McpClient::new("stdio-oversized", "1"));
    client.connect(transport.clone()).await.expect("connect");
    let started = tokio::time::Instant::now();
    let error = call_mcp_tool(
        client.as_ref(),
        McpToolCallParams { name: "echo".to_owned(), arguments: Some(aiden_json::json!({ "text": "hi" })) },
        CallOptions { timeout_ms: Some(10_000), ..CallOptions::default() },
    )
    .await
    .unwrap_err();
    assert!(error.message().to_lowercase().contains("closed"), "unexpected error: {}", error.message());
    assert!(started.elapsed() < Duration::from_secs(5), "the call failed when the oversized reply arrived");
    client.close().await.expect("close");
}

/// A shell server that answers `initialize` once and then waits for its stdin to close.
fn shell_transport(script: &str) -> (Arc<StdioTransport>, Arc<Mutex<Vec<String>>>) {
    let records = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&records);
    let transport = StdioTransport::new(McpStdioTransportOptions {
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        environment: aiden_core::EnvSnapshot::capture(aiden_mcp::transport::DEFAULT_INHERITED_ENV_VARS),
        close_grace_ms: Some(300),
        on_stderr_record: Some(Arc::new(move |record: &str| {
            sink.lock().unwrap_or_else(PoisonError::into_inner).push(record.to_owned())
        })),
        ..McpStdioTransportOptions::default()
    });
    (transport, records)
}

const SHELL_INITIALIZE: &str = r#"
read -r line
id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"stderr","version":"1"}}}\n' "$id"
cat >/dev/null
"#;

/// ts: createMcpStdioTransport defaults stderr to piped framed diagnostics that strip ANSI, group blocks, redact secrets, and flush on close
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stderr_is_framed_redacted_diagnostics_that_flush_on_close() {
    let secret = "stdio-mcp-opaque-secret-6060";
    replace_secret_group("test:stdio-transport-stderr", [secret]);
    let (transport, records) = shell_transport(&format!(
        r#"printf '\033[31m{{\033[0m\n  "error": "{secret}"\n}}\n' >&2
printf 'trailing stderr without newline Bearer supersecrettoken12345' >&2
{SHELL_INITIALIZE}"#
    ));
    let client = Arc::new(McpClient::new("stdio-stderr", "1"));
    client.connect(transport.clone()).await.expect("connect");
    client.close().await.expect("close");

    let records = records.lock().unwrap().clone();
    assert_eq!(records.len(), 2, "{records:?}");
    assert!(!records[0].contains('\u{1b}') && !records[0].contains(secret), "{records:?}");
    assert!(records[0].starts_with("{\n") && records[0].ends_with("\n}"), "{records:?}");
    assert!(records[1].contains("trailing stderr without newline Bearer [redacted]"), "{records:?}");
    let tail = transport.stderr_tail().await.expect("tail");
    assert!(!tail.contains(secret) && !tail.contains("supersecrettoken12345"), "{tail}");
    clear_secret_group("test:stdio-transport-stderr");
}

/// ts: stdio stderr uses a streaming UTF-8 decoder for secrets split across chunks
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_split_inside_a_character_across_stderr_chunks_is_still_redacted() {
    let secret = "clé-secret-mcp-7788";
    replace_secret_group("test:stdio-streaming-stderr", [secret]);
    // `\303\251` is `é`: the pipe delivers its two bytes in separate chunks.
    let (transport, records) = shell_transport(&format!(
        "printf 'cl\\303' >&2\nsleep 0.1\nprintf '\\251-secret-mcp-7788\\n' >&2\n{SHELL_INITIALIZE}"
    ));
    let client = Arc::new(McpClient::new("stdio-streaming-stderr", "1"));
    client.connect(transport.clone()).await.expect("connect");
    client.close().await.expect("close");
    let joined = records.lock().unwrap().join("\n");
    assert!(!joined.contains("secret-mcp-7788"), "{joined}");
    assert!(joined.contains("[redacted]"), "{joined}");
    clear_secret_group("test:stdio-streaming-stderr");
}

/// ts: a failed stdio connection carries its redacted stderr tail on the error
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_stdio_connection_carries_its_redacted_stderr_tail_on_the_error() {
    let secret = "stdio-failure-tail-secret-8899";
    replace_secret_group("test:stdio-failure-tail", [secret]);
    let (transport, records) = shell_transport(&format!("echo 'fatal {secret}' >&2; exit 1"));
    let client = Arc::new(McpClient::new("stdio-failure-tail", "1"));
    let error = client.connect(transport).await.expect_err("the server exits before it answers").to_string();
    assert!(error.contains("MCP server stderr:"), "{error}");
    assert!(error.contains("fatal [redacted]") && !error.contains(secret), "{error}");
    assert!(!records.lock().unwrap().join("\n").contains(secret));
    clear_secret_group("test:stdio-failure-tail");
}

/// `StdioTransport.close` in Pi 1.8.0 (`dist/transports/stdio.js`): a server that stays after its
/// stdin closes gets SIGTERM after 500 ms and may clean up; it is not killed first.
// rust-only: main covers it in Pi's own tests
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_ignores_its_closed_stdin_is_asked_to_stop_before_it_is_killed() {
    let directory = tempfile::tempdir().expect("temp dir");
    let cleaned_up = directory.path().join("cleaned-up");
    let script = format!(
        "trap 'echo yes > \"{}\"; exit 0' TERM\n{SHELL_INITIALIZE}while kill -0 $PPID 2>/dev/null; do sleep 0.05; done\n",
        cleaned_up.display()
    );
    let transport = StdioTransport::new(McpStdioTransportOptions {
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), script],
        environment: aiden_core::EnvSnapshot::capture(aiden_mcp::transport::DEFAULT_INHERITED_ENV_VARS),
        ..McpStdioTransportOptions::default()
    });
    let client = Arc::new(McpClient::new("stdio-cleanup", "1"));
    client.connect(transport.clone()).await.expect("connect");
    let started = tokio::time::Instant::now();
    client.close().await.expect("close");
    assert!(cleaned_up.exists(), "the server was killed without a chance to clean up");
    assert!(started.elapsed() < Duration::from_millis(3_500), "close took {:?}", started.elapsed());
}

/// Quit does not wait for a stubborn server: `kill_now` ends one whose close is still under way.
// rust-only: main leaves it running (`process.once("exit")` only sends SIGTERM)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_ignores_everything_can_be_killed_while_it_is_closing() {
    let script = format!("trap '' TERM\n{SHELL_INITIALIZE}while kill -0 $PPID 2>/dev/null; do sleep 0.05; done\n");
    let transport = StdioTransport::new(McpStdioTransportOptions {
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), script],
        environment: aiden_core::EnvSnapshot::capture(aiden_mcp::transport::DEFAULT_INHERITED_ENV_VARS),
        close_grace_ms: Some(60_000),
        ..McpStdioTransportOptions::default()
    });
    let client = Arc::new(McpClient::new("stdio-stubborn-leader", "1"));
    client.connect(transport.clone()).await.expect("connect");
    let leader = i64::from(transport.pid().expect("pid"));
    let closing = tokio::spawn({
        let client = client.clone();
        async move { client.close().await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(alive(leader), "it ignores its closed stdin");
    transport.kill_now();
    tokio::time::timeout(Duration::from_secs(20), closing).await.expect("bounded").expect("joined").expect("close");
    assert!(!alive(leader));
}

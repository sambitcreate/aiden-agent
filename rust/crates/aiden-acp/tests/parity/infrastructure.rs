//! port-of: main/services/acp/infrastructure.test.ts

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_acp::connection::{AcpClientCapabilityOptions, AcpConnection};
use aiden_acp::environment::{ChildEnvironmentOptions, build_child_environment};
use aiden_acp::errors::redact_secrets;
use aiden_acp::harness::AcpLaunchPurpose;
use aiden_acp::launcher::{AcpLaunchObservers, AcpProcessLauncher};
use aiden_acp::mcp_bridge::{AcpMcpBridge, BridgeInvocation, McpBridgeHandler, McpCallToolResult, sanitize_schema};
use aiden_acp::pid_ledger::{AcpPidLedger, PidLedgerDependencies};
use aiden_acp::process::{AcpProcess, AcpProcessExit, AcpProcessOptions, LineEvent};
use aiden_acp::protocol::McpServer;
use aiden_acp::session_store::{AcpSessionRecordInput, AcpSessionStore};
use aiden_core::{EnvSnapshot, FakeClock};
use aiden_extensions::rpiv_todo::{TodoState, create_todo_extension_runtime};
use aiden_git::executable::ExecPlatform;
use aiden_json::{Value, json};
use aiden_pi_ai::Tool;
use aiden_remote_server::loopback_ports::aiden_loopback_ports;
use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::support::{FakeAgentShared, FakeLauncher, fake_acp_agent_bin};

/// ts: child environment keeps PATH but strips credentials, Electron switches and Aiden state
#[test]
fn child_environment_keeps_path_but_strips_credentials_electron_switches_and_aiden_state() {
    let mut parent_vars: BTreeMap<String, String> = BTreeMap::new();
    parent_vars.insert("PATH".into(), "/usr/bin".into());
    parent_vars.insert("HOME".into(), "/home/me".into());
    parent_vars.insert("gemini_api_key".into(), "secret".into());
    parent_vars.insert("ELECTRON_RUN_AS_NODE".into(), "1".into());
    parent_vars.insert("NODE_OPTIONS".into(), "--inspect".into());
    parent_vars.insert("AIDEN_TOKEN".into(), "x".into());
    parent_vars.insert("GEMINI_HOME".into(), "/wrong".into());

    let snapshot = EnvSnapshot::from_pairs(parent_vars);
    let mut set = BTreeMap::new();
    set.insert("GEMINI_HOME".into(), "/state".into());
    let env = build_child_environment(
        &ChildEnvironmentOptions { strip: vec!["GEMINI_API_KEY".into()], set },
        &snapshot,
        ExecPlatform::Linux,
    );
    assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
    assert_eq!(env.get("HOME").map(String::as_str), Some("/home/me"));
    assert_eq!(env.get("GEMINI_HOME").map(String::as_str), Some("/state"));
    for name in ["gemini_api_key", "ELECTRON_RUN_AS_NODE", "NODE_OPTIONS", "AIDEN_TOKEN"] {
        assert_eq!(env.get(name), None, "{name}");
    }
}

/// ts: redaction removes tokens, keys and OAuth parameters
#[test]
fn redaction_removes_tokens_keys_and_oauth_parameters() {
    let redacted = redact_secrets(
        r#"Bearer abcdefghijklmnop ya29.a0AbC AIzaSyD-abcdefghijklmnopqrstu https://x/?code=4/abc&state=xyz refresh_token":"1//0gAbCdEfGhIjKlMnOpQrStUv"#,
    );
    for forbidden in ["abcdefghijklmnop", "ya29.a0", "AIzaSyD", "4/abc", "state=xyz", "1//0gAb"] {
        assert!(!redacted.contains(forbidden), "leaked {forbidden} in {redacted}");
    }
}

/// ts: the process wrapper keeps protocol lines, drops stdout noise, and reports stderr lines
#[cfg(unix)]
#[tokio::test]
async fn the_process_wrapper_keeps_protocol_lines_drops_stdout_noise_and_reports_stderr_lines() {
    let dir = tempfile::tempdir().unwrap();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let noise = Arc::new(Mutex::new(Vec::<String>::new()));
    let lines_c = Arc::clone(&lines);
    let noise_c = Arc::clone(&noise);
    let mut env = BTreeMap::new();
    env.insert("PATH".into(), "/usr/bin:/bin".into());

    let child = AcpProcess::spawn(AcpProcessOptions {
        command: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            r#"printf 'Opening in existing browser session.\n{"jsonrpc":"2.0"}\n'; printf 'first\nsecond' >&2"#.into(),
        ],
        cwd: dir.path().to_path_buf(),
        env,
        on_stderr_line: Some(Arc::new(move |l| lines_c.lock().unwrap().push(l.to_owned()))),
        on_stdout_noise: Some(Arc::new(move |l| noise_c.lock().unwrap().push(l.to_owned()))),
        on_spawn: None,
        on_exit: None,
    })
    .unwrap();

    let mut rx = child.take_stdout().unwrap();
    let mut got = Vec::new();
    while let Some(ev) = rx.recv().await {
        if let LineEvent::Line(l) = ev {
            got.push(l);
        }
    }
    let exit = child.exited().await;
    assert_eq!(got, vec![r#"{"jsonrpc":"2.0"}"#]);
    assert_eq!(*noise.lock().unwrap(), vec!["Opening in existing browser session."]);
    assert_eq!(*lines.lock().unwrap(), vec!["first", "second"]);
    assert_eq!(exit.code, Some(0));
    assert_eq!(child.ignored_stdout_lines(), 1);
}

/// ts: protocol lines split across many stdout chunks arrive whole and in order
#[tokio::test]
async fn protocol_lines_split_across_many_stdout_chunks_arrive_whole_and_in_order() {
    let (stdin_w, _stdin_r) = tokio::io::duplex(1024);
    let (mut stdout_w, stdout_r) = tokio::io::duplex(256 * 1024);
    let (_stderr_w, stderr_r) = tokio::io::duplex(1024);
    let (_exit_tx, exit_rx) = watch::channel(None);
    let noise = Arc::new(Mutex::new(Vec::<String>::new()));
    let noise_c = Arc::clone(&noise);

    let child = AcpProcess::from_streams(
        stdin_w,
        stdout_r,
        stderr_r,
        None,
        Some(Arc::new(move |l| noise_c.lock().unwrap().push(l.to_owned()))),
        Arc::new(|_| {}),
        exit_rx,
    );

    let large = format!(r#"{{"jsonrpc":"2.0","id":1,"result":"{}"}}"#, "x".repeat(3 * 1024 * 1024));
    let stream_bytes = format!("{large}\r\nbanner\n{{\"id\":2}}\n{{\"id\":3}}\n{{\"id\":4}}").into_bytes();
    let writer_task = tokio::spawn(async move {
        let mut sizes: Vec<usize> = vec![64 * 1024; 48];
        sizes.extend([7, 1, 13]);
        let mut offset = 0usize;
        for size in sizes {
            if offset >= stream_bytes.len() {
                break;
            }
            let end = (offset + size).min(stream_bytes.len());
            stdout_w.write_all(&stream_bytes[offset..end]).await.unwrap();
            offset = end;
        }
        if offset < stream_bytes.len() {
            stdout_w.write_all(&stream_bytes[offset..]).await.unwrap();
        }
        stdout_w.shutdown().await.unwrap();
    });

    let mut rx = child.take_stdout().unwrap();
    let mut got = Vec::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            LineEvent::Line(l) => got.push(l),
            LineEvent::Error(e) => panic!("unexpected error: {e}"),
        }
    }
    writer_task.await.unwrap();
    assert_eq!(got, vec![large, r#"{"id":2}"#.into(), r#"{"id":3}"#.into(), r#"{"id":4}"#.into()]);
    assert_eq!(*noise.lock().unwrap(), vec!["banner"]);
}

/// ts: an oversized protocol line fails the input stream and closes the agent without an uncaught error
#[tokio::test]
async fn an_oversized_protocol_line_fails_the_input_stream_and_closes_the_agent_without_an_uncaught_error() {
    let (stdin_w, _stdin_r) = tokio::io::duplex(1024);
    let (mut stdout_w, stdout_r) = tokio::io::duplex(256 * 1024);
    let (_stderr_w, stderr_r) = tokio::io::duplex(1024);
    let (exit_tx, exit_rx) = watch::channel(None);
    let signals = Arc::new(Mutex::new(Vec::<String>::new()));
    let sig_c = Arc::clone(&signals);

    let child = AcpProcess::from_streams(
        stdin_w,
        stdout_r,
        stderr_r,
        None,
        None,
        Arc::new(move |sig| {
            sig_c.lock().unwrap().push(sig.to_owned());
            let _ = exit_tx.send(Some(AcpProcessExit {
                code: None,
                signal: Some(sig.to_owned()),
                stderr_tail: String::new(),
            }));
        }),
        exit_rx,
    );

    let mut rx = child.take_stdout().unwrap();
    let mut big = br#"{"jsonrpc":"2.0","id":1,"result":""#.to_vec();
    big.extend(std::iter::repeat_n(b'a', 17 * 1024 * 1024));
    tokio::spawn(async move {
        let _ = stdout_w.write_all(&big).await;
    });

    let ev = rx.recv().await.expect("expected error event");
    match ev {
        LineEvent::Error(err) => assert!(err.message.contains("oversized protocol line")),
        LineEvent::Line(_) => panic!("expected error"),
    }
    let exit = child.exited().await;
    assert_eq!(exit.signal.as_deref(), Some("SIGTERM"));
    assert_eq!(*signals.lock().unwrap(), vec!["SIGTERM"]);
}

#[cfg(unix)]
fn is_pid_running(pid: u32) -> bool {
    let Some(p) = rustix::process::Pid::from_raw(pid as i32) else {
        return false;
    };
    if rustix::process::test_kill_process(p).is_err() {
        return false;
    }
    let out = std::process::Command::new("/bin/ps").args(["-o", "stat=", "-p", &pid.to_string()]).output();
    match out {
        Ok(o) => !String::from_utf8_lossy(&o.stdout).trim().starts_with('Z'),
        Err(_) => false,
    }
}

/// ts: closing a process stops its whole group, including children that ignore TERM
#[cfg(unix)]
#[tokio::test]
async fn closing_a_process_stops_its_whole_group_including_children_that_ignore_term() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("grandchild.pid");
    let script =
        format!(r#"trap '' TERM; /bin/sh -c "trap '' TERM; sleep 60" & echo $! > "{}"; sleep 60"#, pid_file.display());
    let mut env = BTreeMap::new();
    env.insert("PATH".into(), "/usr/bin:/bin".into());
    let child = AcpProcess::spawn(AcpProcessOptions {
        command: "/bin/sh".into(),
        args: vec!["-c".into(), script],
        cwd: dir.path().to_path_buf(),
        env,
        on_stderr_line: None,
        on_stdout_noise: None,
        on_spawn: None,
        on_exit: None,
    })
    .unwrap();

    for _ in 0..50 {
        if pid_file.exists() && !std::fs::read_to_string(&pid_file).unwrap_or_default().trim().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let grandchild: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    child.close().await;
    assert!(!child.alive());
    for _ in 0..100 {
        if !is_pid_running(grandchild) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!is_pid_running(grandchild), "the grandchild that ignored TERM was killed with its group");
}

/// ts: an agent still running when Aiden exits is killed with the app
#[cfg(unix)]
#[tokio::test]
async fn an_agent_still_running_when_aiden_exits_is_killed_with_the_app() {
    // The app (a real process using AcpProcess::spawn) starts an agent that ignores TERM and
    // exits with std::process::exit before any teardown runs: no close(), no Drop.
    let dir = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(fake_acp_agent_bin())
        .args(["--test-exit-kill", &dir.path().to_string_lossy()])
        .output()
        .expect("run exit-kill helper");
    assert!(out.status.success(), "helper failed: {}", String::from_utf8_lossy(&out.stderr));
    let agent_pid: i64 = String::from_utf8_lossy(&out.stdout).trim().parse().expect("printed child pid");
    assert!(agent_pid > 1 && agent_pid <= i64::from(i32::MAX));
    let agent_pid = agent_pid as u32;
    let running = || is_pid_running(agent_pid);
    for _ in 0..100 {
        if !running() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let alive = running();
    if let Some(p) = rustix::process::Pid::from_raw(agent_pid as i32) {
        let _unused = rustix::process::kill_process(p, rustix::process::Signal::KILL);
    }
    assert!(!alive, "the agent did not outlive the app");
}

/// ts: finished requests to a running agent are not kept alive until it exits
#[tokio::test]
async fn finished_requests_to_a_running_agent_are_not_kept_alive_until_it_exits() {
    // TS counts the AbortSignals of 20 finished requests still reachable after GC. The live-heap
    // oracle here: 20 finished requests, each with its own cancellation token, must leave no
    // per-request memory behind while the agent keeps running (measured alone in a child process).
    if crate::heap_meter::is_probe_child() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = FakeLauncher::new(FakeAgentShared::new());
        let launched = launcher
            .launch(AcpLaunchPurpose::Chat, &dir.path().to_string_lossy(), AcpLaunchObservers::default())
            .await
            .unwrap();
        let conn =
            AcpConnection::new(Arc::clone(launched.process()), None, AcpClientCapabilityOptions { file_system: false });
        // Warm-up: the connection's own buffers reach their steady size.
        for _ in 0..5 {
            conn.logout(Some(&CancellationToken::new())).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let baseline = crate::heap_meter::live_bytes();
        let tasks_before = tokio::runtime::Handle::current().metrics().num_alive_tasks();
        let mut per_request = Vec::new();
        for _ in 0..20 {
            let before = crate::heap_meter::live_bytes();
            let cancel = CancellationToken::new();
            conn.logout(Some(&cancel)).await.unwrap();
            per_request.push(crate::heap_meter::live_bytes() - before);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let retained = crate::heap_meter::live_bytes() - baseline;
        let tasks_after = tokio::runtime::Handle::current().metrics().num_alive_tasks();
        crate::heap_meter::report(&serde_json::json!({
            "alive": launched.process().alive(),
            "retainedBytes": retained,
            "perRequest": per_request,
            "pending": conn.pending_count(),
            "tasksBefore": tasks_before,
            "tasksAfter": tasks_after,
        }));
        launched.dispose().await;
        return;
    }
    let measured = crate::heap_meter::measure_in_child(
        "infrastructure::finished_requests_to_a_running_agent_are_not_kept_alive_until_it_exits",
    );
    assert_eq!(measured["alive"], serde_json::json!(true), "the agent is still running");
    let retained = measured["retainedBytes"].as_i64().unwrap();
    let one_request =
        measured["perRequest"].as_array().unwrap().iter().filter_map(serde_json::Value::as_i64).max().unwrap();
    assert!(
        retained <= one_request.max(0),
        "{retained} bytes of 20 finished requests are still retained by the running agent (one request: {one_request})"
    );
    assert_eq!(measured["pending"], serde_json::json!(0));
    assert_eq!(measured["tasksAfter"], measured["tasksBefore"], "no per-request task outlives its request");
}

struct FakeProc {
    group: u32,
    command: String,
    env: Vec<String>,
}

struct FakeLedgerSystem {
    procs: HashMap<u32, FakeProc>,
    alive: Mutex<HashSet<u32>>,
    killed: Mutex<Vec<u32>>,
}

impl FakeLedgerSystem {
    fn new(procs: Vec<(u32, FakeProc)>) -> Arc<Self> {
        let alive: HashSet<u32> = procs.iter().map(|(pid, _)| *pid).collect();
        Arc::new(Self { procs: procs.into_iter().collect(), alive: Mutex::new(alive), killed: Mutex::new(Vec::new()) })
    }
}

#[async_trait]
impl PidLedgerDependencies for FakeLedgerSystem {
    fn is_alive(&self, pid: u32) -> bool {
        self.alive.lock().unwrap().contains(&pid)
    }
    async fn command_of(&self, pid: u32) -> Option<String> {
        if self.alive.lock().unwrap().contains(&pid) { self.procs.get(&pid).map(|p| p.command.clone()) } else { None }
    }
    fn kill_group(&self, pgid: u32) {
        self.killed.lock().unwrap().push(pgid);
        let mut alive = self.alive.lock().unwrap();
        let to_remove: Vec<u32> = alive
            .iter()
            .copied()
            .filter(|pid| {
                self.procs.get(pid).is_some_and(|p| p.group == pgid && !p.env.iter().any(|e| e == "IGNORES_KILL=1"))
            })
            .collect();
        for pid in to_remove {
            alive.remove(&pid);
        }
    }
    fn group_exists(&self, pgid: u32) -> bool {
        let alive = self.alive.lock().unwrap();
        alive.iter().any(|pid| self.procs.get(pid).is_some_and(|p| p.group == pgid))
    }
    async fn group_members(&self, pgid: u32) -> Vec<u32> {
        let alive = self.alive.lock().unwrap();
        alive.iter().copied().filter(|pid| self.procs.get(pid).is_some_and(|p| p.group == pgid)).collect()
    }
    async fn has_environment(&self, pid: u32, entry: &str) -> bool {
        if !self.alive.lock().unwrap().contains(&pid) {
            return false;
        }
        self.procs.get(&pid).is_some_and(|p| p.env.iter().any(|e| e == entry))
    }
}

/// ts: the pid ledger only stops survivors still running the recorded binary
#[tokio::test]
async fn the_pid_ledger_only_stops_survivors_still_running_the_recorded_binary() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("processes.json");
    let sys = FakeLedgerSystem::new(vec![
        (10, FakeProc { group: 10, command: "/runtime/agy_acp_server.par --uid=".into(), env: Vec::new() }),
        (20, FakeProc { group: 20, command: "/usr/bin/unrelated".into(), env: Vec::new() }),
    ]);
    let ledger = AcpPidLedger::new(&file, Some(sys.clone()), None);
    ledger.record(10, "/runtime/agy_acp_server.par", None);
    ledger.record(20, "/runtime/agy_acp_server.par", None);
    ledger.record(30, "/runtime/agy_acp_server.par", None);
    ledger.release(Some(30));
    ledger.record(30, "/runtime/agy_acp_server.par", None);

    let reopened = AcpPidLedger::new(&file, Some(sys.clone()), None);
    assert_eq!(reopened.sweep().await, 1);
    assert_eq!(*sys.killed.lock().unwrap(), vec![10]);
    assert!(reopened.snapshot().is_empty());
}

/// ts: the pid ledger stops tools an agent left behind when the agent itself is gone
#[tokio::test]
async fn the_pid_ledger_stops_tools_an_agent_left_behind_when_the_agent_itself_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("processes.json");
    let marker_a = "a".repeat(32);
    let marker_b = "b".repeat(32);
    let sys = FakeLedgerSystem::new(vec![
        (11, FakeProc { group: 10, command: "/bin/zsh -c npm run dev".into(), env: Vec::new() }),
        (12, FakeProc { group: 10, command: "node server.js".into(), env: vec![format!("AIDEN_ACP_RUN={marker_a}")] }),
        (21, FakeProc { group: 20, command: "/runtime/helpers/indexer --watch".into(), env: Vec::new() }),
        (
            31,
            FakeProc {
                group: 30,
                command: "/usr/libexec/unrelated-worker".into(),
                env: vec![format!("AIDEN_ACP_RUN={marker_b}")],
            },
        ),
    ]);
    let ledger = AcpPidLedger::new(&file, Some(sys.clone()), None);
    ledger.record(10, "/runtime/agy_acp_server.par", Some(&marker_a));
    ledger.record(20, "/runtime/agy_acp_server.par", None);
    ledger.record(30, "/runtime/agy_acp_server.par", Some(&marker_a));

    let reopened = AcpPidLedger::new(&file, Some(sys.clone()), None);
    assert_eq!(reopened.sweep().await, 2);
    assert_eq!(*sys.killed.lock().unwrap(), vec![10, 20]);
    assert!(!sys.group_exists(10));
    assert!(sys.group_exists(30));
    assert!(reopened.snapshot().is_empty());
}

/// ts: the pid ledger keeps a group that outlived the kill for the next sweep
#[tokio::test]
async fn the_pid_ledger_keeps_a_group_that_outlived_the_kill_for_the_next_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("processes.json");
    let marker_a = "a".repeat(32);
    let sys = FakeLedgerSystem::new(vec![(
        11,
        FakeProc {
            group: 10,
            command: "node server.js".into(),
            env: vec![format!("AIDEN_ACP_RUN={marker_a}"), "IGNORES_KILL=1".into()],
        },
    )]);
    let ledger = AcpPidLedger::new(&file, Some(sys.clone()), None);
    ledger.record(10, "/runtime/agy_acp_server.par", Some(&marker_a));
    let reopened = AcpPidLedger::new(&file, Some(sys.clone()), None);
    assert_eq!(reopened.sweep().await, 1);
    assert_eq!(reopened.snapshot().iter().map(|e| e.pid).collect::<Vec<_>>(), vec![10]);
    assert_eq!(AcpPidLedger::new(&file, Some(sys), None).snapshot()[0].marker.as_deref(), Some(marker_a.as_str()));
}

/// ts: a crash sweep stops a real tool process whose agent already exited
#[cfg(unix)]
#[tokio::test]
async fn a_crash_sweep_stops_a_real_tool_process_whose_agent_already_exited() {
    use std::os::unix::process::CommandExt;
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("tool.pid");
    let marker = "c".repeat(32);
    // macOS `ps -E` hides the environment of Apple SIP system binaries like `/bin/sleep`,
    // so launch a non-SIP user binary (`node` if present, matching TS `process.execPath`).
    let tool_cmd = ["/opt/homebrew/bin/node", "/usr/local/bin/node", "/usr/bin/node"]
        .into_iter()
        .find(|p| std::path::Path::new(p).is_file())
        .map(|node| format!(r#""{node}" -e "setInterval(() => {{}}, 1000)""#))
        .unwrap_or_else(|| "sleep 60".to_owned());
    let script = format!(r#"{tool_cmd} & echo $! > "{}"; exit 0"#, pid_file.display());
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", &script])
        .env("AIDEN_ACP_RUN", &marker)
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let agent_pid = child.id();
    let _ = child.wait();
    for _ in 0..50 {
        if pid_file.exists() && !std::fs::read_to_string(&pid_file).unwrap_or_default().trim().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let tool_pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(is_pid_running(tool_pid), "the tool outlived its agent");

    let file = dir.path().join("processes.json");
    let ledger = AcpPidLedger::new(&file, None, None);
    ledger.record(agent_pid, "/nonexistent/runtime/agent", Some(&marker));
    let stopped = AcpPidLedger::new(&file, None, None).sweep().await;
    assert_eq!(stopped, 1);
    for _ in 0..100 {
        if !is_pid_running(tool_pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!is_pid_running(tool_pid), "the orphaned tool was stopped with its group");
}

/// ts: session records persist, expire, and ignore corrupt files
#[test]
fn session_records_persist_expire_and_ignore_corrupt_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sessions.json");
    let clock = Arc::new(FakeClock::new(1_000));
    let store = AcpSessionStore::new(&file, Some(clock.clone()));
    store.save(AcpSessionRecordInput {
        chat_id: "c".into(),
        session_id: "s".into(),
        cwd: "/w".into(),
        message_count: 2,
        history_fingerprint: "f".into(),
        host_instructions_fingerprint: None,
        expected_assistant_fingerprint: None,
    });
    assert_eq!(AcpSessionStore::new(&file, Some(clock.clone())).get("c").unwrap().session_id, "s");
    clock.advance(31 * 24 * 60 * 60 * 1000);
    assert_eq!(AcpSessionStore::new(&file, Some(clock)).get("c"), None);
    std::fs::write(&file, "{not json").unwrap();
    assert_eq!(AcpSessionStore::new(&file, None).get("c"), None);
}

/// ts: schema sanitizing keeps the callable subset and drops unknown keywords
#[test]
fn schema_sanitizing_keeps_the_callable_subset_and_drops_unknown_keywords() {
    let schema = sanitize_schema(
        &json!({
            "type": "object",
            "properties": { "name": { "type": "string", "minLength": 1, "$id": "x", "patternProperties": {} } },
            "required": ["name"],
            "$schema": "draft"
        }),
        0,
    )
    .unwrap();
    assert_eq!(
        schema,
        json!({
            "type": "object",
            "required": ["name"],
            "properties": { "name": { "type": "string", "minLength": 1 } }
        })
    );
}

fn advertised_values(schema: &Value) -> Vec<Value> {
    if let Some(any_of) = schema.get("anyOf").and_then(Value::as_array) {
        any_of.iter().flat_map(|v| v.get("enum").and_then(Value::as_array).cloned().unwrap_or_default()).collect()
    } else {
        schema.get("enum").and_then(Value::as_array).cloned().unwrap_or_default()
    }
}

fn object_nodes<'a>(schema: &'a Value, found: &mut Vec<&'a Value>) {
    let Some(obj) = schema.as_object() else {
        return;
    };
    if obj.contains_key("properties") {
        found.push(schema);
    }
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        for v in props.values() {
            object_nodes(v, found);
        }
    }
    if let Some(items) = obj.get("items") {
        object_nodes(items, found);
    }
    if let Some(ap) = obj.get("additionalProperties") {
        object_nodes(ap, found);
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(arr) = obj.get(key).and_then(Value::as_array) {
            for v in arr {
                object_nodes(v, found);
            }
        }
    }
}

/// ts: schema sanitizing keeps literal values, so bridged tools advertise the arguments they accept
#[test]
fn schema_sanitizing_keeps_literal_values_so_bridged_tools_advertise_the_arguments_they_accept() {
    let todo_runtime = create_todo_extension_runtime(TodoState::default(), None).expect("todo runtime");
    let todo_tool = &todo_runtime.extension.tools()[0];
    let original = todo_tool.parameters();
    let sanitized = sanitize_schema(original, 0).unwrap();
    for prop in ["action", "status"] {
        let orig_prop = original.get("properties").unwrap().get(prop).unwrap();
        let expected: Vec<Value> = if let Some(arr) = orig_prop.get("enum").and_then(Value::as_array) {
            arr.clone()
        } else {
            orig_prop
                .get("anyOf")
                .and_then(Value::as_array)
                .unwrap()
                .iter()
                .map(|v| v.get("const").unwrap().clone())
                .collect()
        };
        assert_eq!(advertised_values(sanitized.get("properties").unwrap().get(prop).unwrap()), expected, "{prop}");
    }
    let validator = jsonschema::validator_for(&serde_json::to_value(original).unwrap()).unwrap();
    for action in advertised_values(sanitized.get("properties").unwrap().get("action").unwrap()) {
        assert!(
            validator.is_valid(&serde_json::json!({ "action": serde_json::to_value(&action).unwrap() })),
            "{action:?} is accepted by original todo schema"
        );
    }

    // `createDeviceAgentTools(...).find(device_open).parameters`, byte for byte as TypeBox emits
    // `Type.Object({ hostId, deviceId, platform }, { additionalProperties: false })`
    // (main/services/devices/device-tools.ts). The device tools themselves are v0.5 (plan §10:
    // simulators/devices), so the schema is spelled out here.
    let device_id = |description: &str| {
        json!({
            "minLength": 1,
            "maxLength": 128,
            "pattern": "^[A-Za-z0-9][A-Za-z0-9._-]*$",
            "description": description,
            "type": "string"
        })
    };
    let device_schema = json!({
        "additionalProperties": false,
        "type": "object",
        "properties": {
            "hostId": device_id("Device host from device_list. Defaults to this Mac (\"local\")."),
            "deviceId": device_id("Simulator UDID or emulator serial (or AVD name while it is off) from device_list."),
            "platform": {
                "description": "ios or android. Needed when deviceId is omitted and both platforms are available.",
                "anyOf": [{ "const": "ios", "type": "string" }, { "const": "android", "type": "string" }]
            }
        }
    });
    let san_dev = sanitize_schema(&device_schema, 0).unwrap();
    let platforms = advertised_values(san_dev.get("properties").unwrap().get("platform").unwrap());
    assert_eq!(platforms, vec![json!("ios"), json!("android")]);
    let dev_validator = jsonschema::validator_for(&serde_json::to_value(&device_schema).unwrap()).unwrap();
    for platform in &platforms {
        assert!(dev_validator.is_valid(&serde_json::json!({ "platform": serde_json::to_value(platform).unwrap() })));
    }

    let target = sanitize_schema(
        &json!({
            "anyOf": [
                { "type": "object", "properties": { "kind": { "const": "url" }, "url": { "type": "string" } }, "required": ["kind", "url"] },
                { "type": "object", "properties": { "kind": { "const": "environment-port" }, "port": { "type": "integer" } }, "required": ["kind", "port"] }
            ]
        }),
        0,
    )
    .unwrap();
    let variants: Vec<Value> = target
        .get("anyOf")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|v| v.get("properties").unwrap().get("kind").unwrap().get("enum").unwrap().clone())
        .collect();
    assert_eq!(variants, vec![json!(["url"]), json!(["environment-port"])]);
}

/// ts: schema sanitizing never requires a property it does not describe
#[test]
fn schema_sanitizing_never_requires_a_property_it_does_not_describe() {
    let sanitized = sanitize_schema(
        &json!({
            "type": "object",
            "properties": { "payload": {}, "name": { "type": "string" } },
            "required": ["payload", "name"]
        }),
        0,
    )
    .unwrap();
    let todo_runtime = create_todo_extension_runtime(TodoState::default(), None).expect("todo runtime");
    let todo_sanitized = sanitize_schema(todo_runtime.extension.tools()[0].parameters(), 0).unwrap();
    let mut nodes = Vec::new();
    object_nodes(&sanitized, &mut nodes);
    object_nodes(&todo_sanitized, &mut nodes);
    for node in nodes {
        if let Some(req) = node.get("required").and_then(Value::as_array) {
            let props = node.get("properties").and_then(Value::as_object).unwrap();
            for r in req {
                let key = r.as_str().unwrap();
                assert!(props.contains_key(key), "{key} is required and described");
            }
        }
    }
    let mut req: Vec<String> = sanitized
        .get("required")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    req.sort();
    assert_eq!(req, vec!["name", "payload"]);
}

struct RecordingBridgeHandler(Arc<Mutex<Vec<BridgeInvocation>>>);

#[async_trait]
impl McpBridgeHandler for RecordingBridgeHandler {
    async fn on_call(&self, invocation: BridgeInvocation) -> McpCallToolResult {
        self.0.lock().unwrap().push(invocation);
        McpCallToolResult::text("ok")
    }
}

/// ts: the tool bridge's port is Aiden's own while it listens
#[tokio::test]
async fn the_tool_bridges_port_is_aidens_own_while_it_listens() {
    let bridge = AcpMcpBridge::new(&[], Arc::new(RecordingBridgeHandler(Arc::new(Mutex::new(Vec::new())))));
    let McpServer::Http { url, .. } = bridge.start().await.unwrap();
    let port = url::Url::parse(&url).unwrap().port().unwrap();
    assert!(aiden_loopback_ports().has(port));
    bridge.close().await;
    assert!(!aiden_loopback_ports().has(port));
}

/// ts: the tool bridge requires its bearer token and validates arguments against the original schema
#[tokio::test]
async fn the_tool_bridge_requires_its_bearer_token_and_validates_arguments_against_the_original_schema() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let tool = Tool {
        name: "lookup".into(),
        description: "d".into(),
        parameters: json!({
            "type": "object",
            "properties": { "value": { "type": "string" } },
            "required": ["value"]
        }),
        constrained_sampling: None,
    };
    let bridge = AcpMcpBridge::new(&[tool], Arc::new(RecordingBridgeHandler(Arc::clone(&calls))));
    let McpServer::Http { url, headers, .. } = bridge.start().await.unwrap();
    let auth = headers[0].value.clone();

    let url_unauth = url.clone();
    let unauth_status = tokio::task::spawn_blocking(move || {
        let agent = ureq::Agent::config_builder().http_status_as_error(false).build().new_agent();
        agent.post(&url_unauth).send(b"{}").unwrap().status().as_u16()
    })
    .await
    .unwrap();
    assert_eq!(unauth_status, 401);

    let call = |args: Value| {
        let u = url.clone();
        let a = auth.clone();
        async move {
            let body = serde_json::to_string(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "aiden_lookup", "arguments": args }
            }))
            .unwrap();
            tokio::task::spawn_blocking(move || {
                let agent = ureq::Agent::new_with_defaults();
                agent
                    .post(&u)
                    .header("authorization", &a)
                    .header("content-type", "application/json")
                    .send(body.as_bytes())
                    .unwrap()
                    .into_body()
                    .read_to_string()
                    .unwrap()
            })
            .await
            .unwrap()
        }
    };

    assert!(call(json!({ "value": 3 })).await.contains("do not match"));
    assert_eq!(calls.lock().unwrap().len(), 0);
    assert!(call(json!({ "value": "x" })).await.contains(r#""ok""#));
    assert_eq!(calls.lock().unwrap().len(), 1);
    bridge.set_tools(&[]);
    assert!(call(json!({ "value": "x" })).await.contains("not available"));
    bridge.close().await;
}

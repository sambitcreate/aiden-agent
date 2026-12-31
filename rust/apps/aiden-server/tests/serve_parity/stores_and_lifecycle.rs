//! port-of: packages/cli/tests/parity.test.mjs

use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_mcp::transport::list_observed_processes;
use aiden_server::serve_lifetime::{
    RecordedMcpGroup, StartDaemonOptions, acquire_lease, atomic_json, daemon_socket, daemon_status, lease_guard_path,
    pid_alive, process_command_line, record_serve_mcp_groups, recover_stale_serve_lease,
    recover_stale_serve_lease_with_hook, remote_daemon_command, start_daemon, stop_daemon,
};
use aiden_server::serve_parity::state::JsonStore;
use aiden_server::serve_startup::{ServeOptions, schedule_admin_command, serve};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;

use super::support::temp_dir;

fn test_dirs(base: &Path) -> (PathBuf, EnvSnapshot) {
    let home = base.join("home");
    let agent = base.join("agent");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&agent).unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    vars.retain(|(k, _)| k != "HOME" && k != "AIDEN_CODING_AGENT_DIR" && k != "AIDEN_SERVE_DETACHED");
    vars.push(("HOME".into(), home.to_string_lossy().into_owned()));
    vars.push(("AIDEN_CODING_AGENT_DIR".into(), agent.to_string_lossy().into_owned()));
    (agent, EnvSnapshot::from_pairs(vars))
}

fn on_ready_oneshot() -> (Arc<dyn Fn() + Send + Sync>, tokio::sync::oneshot::Receiver<()>) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let slot = Arc::new(Mutex::new(Some(tx)));
    let cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Some(sender) = slot.lock().unwrap().take() {
            let _ignored = sender.send(());
        }
    });
    (cb, rx)
}

fn process_running_non_zombie(pid: u32) -> bool {
    let Ok(pid_i32) = i32::try_from(pid) else {
        return false;
    };
    if !pid_alive(pid_i32) {
        return false;
    }
    let out = Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output();
    match out {
        Ok(o) if o.status.success() => {
            let stat = String::from_utf8_lossy(&o.stdout);
            let trimmed = stat.trim();
            !trimmed.is_empty() && !trimmed.starts_with('Z')
        }
        _ => false,
    }
}

/// ts: atomic stores serialize mutations, protect credentials, wait for a same-process holder, and refuse corruption
#[tokio::test]
async fn atomic_stores_serialize_mutations_protect_credentials_and_reject_contention() {
    let dir = temp_dir();
    let file = dir.path().join("store.json");
    let store = JsonStore::new(&file, json!([]));
    let mut handles = Vec::new();
    for i in 0..10 {
        let s = store.clone();
        handles.push(tokio::spawn(async move {
            s.update(|draft| {
                draft.as_array_mut().unwrap().push(json!(i));
                Ok(())
            })
            .await
            .unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert_eq!(store.load().await.unwrap().as_array().unwrap().len(), 10);
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

    let mut lease = acquire_lease(&file, false, None).unwrap();
    let contended = JsonStore::new(&file, json!([])).update(|_| Ok(())).await.unwrap_err();
    assert!(contended.contains("Another Aiden process"), "{contended}");
    lease.release();

    fs::write(&file, "broken").unwrap();
    let corrupt = store.update(|_| Ok(())).await.unwrap_err();
    assert!(corrupt.contains("Cannot read"), "{corrupt}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "broken");
}

/// ts: two JsonStores on one file serialize same-process writes instead of failing or losing entries
/// rust-only: main v0.74 (#1114): two stores for one file take turns, and neither tells a paired
/// client that another process owns it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_stores_of_one_process_take_turns_on_their_file() {
    let dir = temp_dir();
    let file = dir.path().join("workspaces.json");
    let changes = (0..40).map(|i| {
        let store = JsonStore::new(&file, json!([]));
        tokio::spawn(async move {
            let push = |draft: &mut serde_json::Value| {
                draft.as_array_mut().unwrap().push(json!(i));
                Ok(())
            };
            store.update(push).await
        })
    });
    for change in changes.collect::<Vec<_>>() {
        change.await.unwrap().unwrap();
    }
    assert_eq!(JsonStore::new(&file, json!([])).load().await.unwrap().as_array().unwrap().len(), 40);
}

/// ts: a stale CLI lease cannot be reclaimed by two processes
#[tokio::test]
async fn stale_cli_lease_cannot_be_reclaimed_by_two_processes() {
    let dir = temp_dir();
    let file = dir.path().join("shared.json");
    // Simulate a crashed process that left behind `shared.json.lock` with a dead PID.
    let dead = Command::new("true").spawn().unwrap();
    let dead_pid = dead.id();
    let _ignored = dead.wait_with_output();
    let lock_dir = dir.path().join("shared.json.lock");
    fs::create_dir_all(&lock_dir).unwrap();
    atomic_json(&lock_dir.join("owner.json"), &json!({ "pid": dead_pid, "startedAt": 1 })).unwrap();

    // First contender reclaims the stale lease; second contender sees contention while first holds it.
    let mut first = acquire_lease(&file, false, None).unwrap();
    let second = acquire_lease(&file, false, None);
    assert!(second.is_err());
    assert!(second.err().unwrap().contains("Another Aiden process owns"));

    // Cross-process contender (using python3 flock on the exact guard file) also sees contention!
    let guard = lease_guard_path(&file);
    let py = Command::new("python3")
        .args([
            "-c",
            "import fcntl, sys; f=open(sys.argv[1],'r+'); fcntl.flock(f, fcntl.LOCK_EX|fcntl.LOCK_NB)",
            &guard.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(!py.success(), "competing process must be blocked by OS flock");
    first.release();

    // After release, another process can acquire the OS flock cleanly.
    let py2 = Command::new("python3")
        .args([
            "-c",
            "import fcntl, sys; f=open(sys.argv[1],'r+'); fcntl.flock(f, fcntl.LOCK_EX|fcntl.LOCK_NB)",
            &guard.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(py2.success());
}

/// ts: a failed same-process reacquire keeps the cross-process guard held
#[tokio::test]
async fn failed_same_process_reacquire_keeps_cross_process_guard_held() {
    let dir = temp_dir();
    let file = dir.path().join("held.json");
    let mut lease = acquire_lease(&file, false, None).unwrap();
    let err = acquire_lease(&file, false, None).err().unwrap();
    assert!(err.contains("Another Aiden process owns"), "{err}");

    let guard = lease_guard_path(&file);
    let _ignored = fs::read(&guard).unwrap();
    // Competing OS process MUST still fail to flock after the failed same-process reacquire!
    let py = Command::new("python3")
        .args([
            "-c",
            "import fcntl, sys; f=open(sys.argv[1],'r+'); fcntl.flock(f, fcntl.LOCK_EX|fcntl.LOCK_NB)",
            &guard.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(!py.success(), "failed same-process reacquire must not drop the cross-process flock guard");
    lease.release();
}

/// ts: CLI new-protocol metadata with a recycled live pid is reclaimable
#[test]
fn cli_new_protocol_metadata_with_recycled_live_pid_is_reclaimable() {
    let dir = temp_dir();
    let file = dir.path().join("writer.json");
    let lock = dir.path().join("writer.json.lock");
    fs::create_dir_all(&lock).unwrap();
    atomic_json(&lock.join("owner.json"), &json!({ "pid": std::process::id(), "startedAt": 1 })).unwrap();
    let err = acquire_lease(&file, false, None).err().unwrap();
    assert!(err.contains("Another Aiden process owns"), "{err}");

    atomic_json(
        &lock.join("owner.json"),
        &json!({ "protocol": "flock-v1", "pid": std::process::id(), "startedAt": 1 }),
    )
    .unwrap();
    let mut lease = acquire_lease(&file, false, None).unwrap();
    lease.release();
}

/// ts: CLI lease reclaims null owner metadata under a free guard
#[test]
fn cli_lease_reclaims_null_owner_metadata_under_free_guard() {
    let dir = temp_dir();
    let file = dir.path().join("writer.json");
    let lock = dir.path().join("writer.json.lock");
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("owner.json"), "null").unwrap();
    let mut lease = acquire_lease(&file, false, None).unwrap();
    let owner: Value = serde_json::from_str(&fs::read_to_string(lock.join("owner.json")).unwrap()).unwrap();
    assert_eq!(owner["protocol"], "flock-v1");
    lease.release();
}

/// ts: daemon lifecycle and control refuse unsafe existing directories before touching their contents
#[tokio::test]
async fn daemon_lifecycle_and_control_refuse_unsafe_existing_directories() {
    let base = temp_dir();
    let (_agent, env) = test_dirs(base.path());
    let unsafe_dir = base.path().join("shared");
    fs::create_dir(&unsafe_dir).unwrap();
    fs::set_permissions(&unsafe_dir, fs::Permissions::from_mode(0o777)).unwrap();
    let marker = unsafe_dir.join("serve.sock");
    fs::write(&marker, "preserve existing object").unwrap();

    assert!(daemon_status(&unsafe_dir, &env).unwrap_err().contains("storage must be a private"));
    assert!(recover_stale_serve_lease(&unsafe_dir, &env).unwrap_err().contains("storage must be a private"));
    assert!(
        remote_daemon_command(&unsafe_dir, "workspace", &["list".into()], &env)
            .await
            .unwrap_err()
            .message
            .contains("storage must be a private")
    );
    assert!(
        serve(&unsafe_dir, CancellationToken::new(), ServeOptions { remote: false, ..ServeOptions::default() }, &env)
            .await
            .unwrap_err()
            .contains("storage must be a private")
    );
    assert!(
        start_daemon(&unsafe_dir, StartDaemonOptions::default(), &env)
            .await
            .unwrap_err()
            .contains("storage must be a private")
    );
    assert!(
        stop_daemon(&unsafe_dir, Duration::from_secs(1), &env).await.unwrap_err().contains("storage must be a private")
    );

    assert_eq!(fs::read_to_string(&marker).unwrap(), "preserve existing object");
    assert_eq!(fs::metadata(&unsafe_dir).unwrap().mode() & 0o777, 0o777);

    let alias = base.path().join("alias");
    std::os::unix::fs::symlink(&unsafe_dir, &alias).unwrap();
    assert!(
        serve(&alias, CancellationToken::new(), ServeOptions { remote: false, ..ServeOptions::default() }, &env)
            .await
            .unwrap_err()
            .contains("storage must be a private")
    );

    let missing = base.path().join("new-private");
    assert!(!daemon_status(&missing, &env).unwrap().running);
    assert_eq!(fs::metadata(&missing).unwrap().mode() & 0o777, 0o700);
}

/// ts: serve routes concurrent CLI commands and releases its lease on shutdown
#[tokio::test]
async fn serve_routes_concurrent_cli_commands_and_releases_lease_on_shutdown() {
    let dir = temp_dir();
    let (agent, env) = test_dirs(dir.path());
    let cancel = CancellationToken::new();
    let (on_ready, rx) = on_ready_oneshot();
    let d = agent.clone();
    let c = cancel.clone();
    let e = env.clone();
    let handle = tokio::spawn(async move {
        serve(&d, c, ServeOptions { remote: false, on_ready: Some(on_ready), ..ServeOptions::default() }, &e).await
    });
    rx.await.unwrap();
    let listed = schedule_admin_command(&agent, &["list".into()], &env).await.unwrap();
    assert_eq!(listed, json!([]));
    // Control socket MUST refuse secret-bearing/admin commands (`auth`, `provider`, `mcp`)!
    for forbidden in ["auth", "provider", "mcp"] {
        let err = remote_daemon_command(&agent, forbidden, &["list".into()], &env).await.unwrap_err();
        assert!(
            err.message.contains("not allowed")
                || err.message.contains("refused")
                || err.message.contains("Unsupported")
                || err.message.contains("Invalid daemon command"),
            "expected forbidden command {forbidden} to be refused, got: {}",
            err.message
        );
    }
    cancel.cancel();
    handle.await.unwrap().unwrap();
    let mut lease = acquire_lease(&agent.join("serve"), false, None).unwrap();
    lease.release();
}

/// ts: daemon control socket decodes multi-byte UTF-8 split across chunks on both sides
#[tokio::test]
async fn daemon_control_socket_decodes_multibyte_utf8_split_across_chunks() {
    // Client side: fake daemon streams a 2-byte-character reply in odd-sized chunks (65,537 bytes).
    let fake = temp_dir();
    let (fake_agent, fake_env) = test_dirs(fake.path());
    let text = "é".repeat(300_000);
    let sock_path = daemon_socket(&fake_agent);
    let listener = UnixListener::bind(&sock_path).unwrap();
    let text_clone = text.clone();
    let fake_task = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut req_buf = [0u8; 1024];
        let _ignored = sock.read(&mut req_buf).await;
        let payload = format!("{}\n", json!({ "result": { "text": text_clone } }));
        let bytes = payload.as_bytes();
        let mut offset = 0;
        while offset < bytes.len() {
            let next = (offset + 65_537).min(bytes.len());
            sock.write_all(&bytes[offset..next]).await.unwrap();
            offset = next;
        }
        let _ignored = sock.shutdown().await;
    });
    let received = remote_daemon_command(&fake_agent, "schedule", &["list".into()], &fake_env).await.unwrap();
    fake_task.await.unwrap();
    let recv_text = received["text"].as_str().unwrap();
    assert!(!recv_text.contains('\u{FFFD}'));
    assert_eq!(recv_text, text);

    // Server side: request whose non-ASCII argument straddles two socket writes inside 3-byte ☕.
    let dir = temp_dir();
    let (agent, env) = test_dirs(dir.path());
    let cancel = CancellationToken::new();
    let (on_ready, rx) = on_ready_oneshot();
    let d = agent.clone();
    let c = cancel.clone();
    let e = env.clone();
    let handle = tokio::spawn(async move {
        serve(&d, c, ServeOptions { remote: false, on_ready: Some(on_ready), ..ServeOptions::default() }, &e).await
    });
    rx.await.unwrap();
    let folder = dir.path().join("wörkspace-☕");
    fs::create_dir(&folder).unwrap();
    let request = format!("{}\n", json!({ "command": "workspace", "args": ["add", folder.to_string_lossy()] }));
    let req_bytes = request.as_bytes();
    let cup = "☕".as_bytes();
    let pos = req_bytes.windows(cup.len()).position(|w| w == cup).unwrap() + 1;
    let mut client = UnixStream::connect(daemon_socket(&agent)).await.unwrap();
    client.write_all(&req_bytes[..pos]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    client.write_all(&req_bytes[pos..]).await.unwrap();
    let mut reply_buf = Vec::new();
    client.read_to_end(&mut reply_buf).await.unwrap();
    let reply: Value = serde_json::from_slice(&reply_buf).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    let listed = remote_daemon_command(&agent, "workspace", &["list".into()], &env).await.unwrap();
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|w| { w["folderPath"].as_str().unwrap_or("").ends_with("wörkspace-☕") })
    );
    cancel.cancel();
    handle.await.unwrap().unwrap();
}

/// ts: foreground serve recovers a legacy stale lease naming a recycled foreign pid
#[tokio::test]
async fn foreground_serve_recovers_legacy_stale_lease_naming_recycled_foreign_pid() {
    let dir = temp_dir();
    let (agent, env) = test_dirs(dir.path());
    let lock = agent.join("serve.lock");
    let mut foreign = Command::new("sleep").arg("30").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let foreign_pid = foreign.id();
    fs::create_dir(&lock).unwrap();
    atomic_json(&lock.join("owner.json"), &json!({ "pid": foreign_pid, "startedAt": 1 })).unwrap();
    fs::write(daemon_socket(&agent), "stale socket").unwrap();

    let cancel = CancellationToken::new();
    let (on_ready, rx) = on_ready_oneshot();
    let d = agent.clone();
    let c = cancel.clone();
    let e = env.clone();
    let handle = tokio::spawn(async move {
        serve(&d, c, ServeOptions { remote: false, on_ready: Some(on_ready), ..ServeOptions::default() }, &e).await
    });
    rx.await.unwrap();
    assert!(fs::metadata(daemon_socket(&agent)).unwrap().file_type().is_socket());
    assert!(pid_alive(foreign_pid as i32), "recovery must not signal foreign process");
    let owner: Value = serde_json::from_str(&fs::read_to_string(lock.join("owner.json")).unwrap()).unwrap();
    assert_eq!(owner["pid"].as_u64(), Some(u64::from(std::process::id())));
    cancel.cancel();
    handle.await.unwrap().unwrap();
    let _ignored = foreign.kill();
    let _ignored = foreign.wait();
}

/// ts: serve lifecycle recovers stale leases and never signals a recycled PID
#[tokio::test]
async fn serve_lifecycle_recovers_stale_leases_and_never_signals_recycled_pid() {
    let dir = temp_dir();
    let (agent, env) = test_dirs(dir.path());
    assert!(!daemon_status(&agent, &env).unwrap().running);
    assert!(stop_daemon(&agent, Duration::from_secs(1), &env).await.unwrap_err().contains("not running"));

    // Dead PID lock is reclaimed.
    let dead = Command::new("true").spawn().unwrap();
    let dead_pid = dead.id();
    let _ignored = dead.wait_with_output();
    fs::create_dir_all(agent.join("serve.lock")).unwrap();
    atomic_json(&agent.join("serve.lock/owner.json"), &json!({ "pid": dead_pid, "startedAt": 1 })).unwrap();
    assert!(recover_stale_serve_lease(&agent, &env).unwrap());
    assert!(!agent.join("serve.lock").exists());

    // Live Aiden process that is NOT the daemon: status not-running, stop refuses, recovery leaves alone.
    fs::create_dir_all(agent.join("serve.lock")).unwrap();
    atomic_json(&agent.join("serve.lock/owner.json"), &json!({ "pid": std::process::id(), "startedAt": 1 })).unwrap();
    assert!(!daemon_status(&agent, &env).unwrap().running);
    assert!(stop_daemon(&agent, Duration::from_secs(1), &env).await.unwrap_err().contains("not the daemon"));
    assert!(agent.join("serve.lock").exists());
    assert!(!recover_stale_serve_lease(&agent, &env).unwrap());
    fs::remove_dir_all(agent.join("serve.lock")).unwrap();

    // Live foreign PID: lock cleared without signalling foreign process.
    let mut foreign = Command::new("sleep").arg("30").spawn().unwrap();
    let fpid = foreign.id();
    fs::create_dir_all(agent.join("serve.lock")).unwrap();
    atomic_json(&agent.join("serve.lock/owner.json"), &json!({ "pid": fpid, "startedAt": 1 })).unwrap();
    assert!(stop_daemon(&agent, Duration::from_secs(1), &env).await.unwrap_err().contains("not running"));
    assert!(!agent.join("serve.lock").exists());
    assert!(pid_alive(fpid as i32));
    let _ignored = foreign.kill();
    let _ignored = foreign.wait();

    // Corrupt owner.json and non-positive PID treated as dead.
    fs::create_dir_all(agent.join("serve.lock")).unwrap();
    fs::write(agent.join("serve.lock/owner.json"), "{not json").unwrap();
    assert!(recover_stale_serve_lease(&agent, &env).unwrap());
    assert!(!agent.join("serve.lock").exists());
    fs::create_dir_all(agent.join("serve.lock")).unwrap();
    atomic_json(&agent.join("serve.lock/owner.json"), &json!({ "pid": 0, "startedAt": 1 })).unwrap();
    assert!(recover_stale_serve_lease(&agent, &env).unwrap());
    assert!(pid_alive(std::process::id() as i32));
}

/// ts: serve cleanup cannot remove a replacement owner or socket
#[test]
fn serve_cleanup_cannot_remove_replacement_owner_or_socket() {
    let dir = temp_dir();
    let (agent, env) = test_dirs(dir.path());
    let resource = agent.join("serve");
    let dead = Command::new("true").spawn().unwrap();
    let dead_pid = dead.id();
    let _ignored = dead.wait_with_output();
    fs::create_dir_all(agent.join("serve.lock")).unwrap();
    atomic_json(&agent.join("serve.lock/owner.json"), &json!({ "pid": dead_pid, "startedAt": 1 })).unwrap();
    fs::write(daemon_socket(&agent), "stale socket").unwrap();

    let mut attempted = false;
    let recovered = recover_stale_serve_lease_with_hook(&agent, &env, |_| {
        attempted = true;
        // While cleanup holds the permanent flock guard, no replacement can take the lease.
        let err = acquire_lease(&resource, false, None).err().unwrap();
        assert!(err.contains("Another Aiden process owns"), "{err}");
    })
    .unwrap();
    assert!(recovered);
    assert!(attempted);

    let mut lease = acquire_lease(&resource, false, None).unwrap();
    fs::write(daemon_socket(&agent), "replacement socket").unwrap();
    assert!(!recover_stale_serve_lease(&agent, &env).unwrap());
    assert_eq!(fs::read_to_string(daemon_socket(&agent)).unwrap(), "replacement socket");
    let owner: Value = serde_json::from_str(&fs::read_to_string(agent.join("serve.lock/owner.json")).unwrap()).unwrap();
    assert_eq!(owner["pid"].as_u64(), Some(u64::from(std::process::id())));
    lease.release();
}

/// ts: serve status clears retired new-protocol metadata despite a recycled live pid
#[test]
fn serve_status_clears_retired_new_protocol_metadata_despite_recycled_live_pid() {
    let dir = temp_dir();
    let (agent, env) = test_dirs(dir.path());
    let lock = agent.join("serve.lock");
    fs::create_dir(&lock).unwrap();
    atomic_json(
        &lock.join("owner.json"),
        &json!({ "protocol": "flock-v1", "pid": std::process::id(), "startedAt": 1, "token": "retired" }),
    )
    .unwrap();
    fs::write(daemon_socket(&agent), "retired socket").unwrap();
    assert!(!daemon_status(&agent, &env).unwrap().running);
    assert!(!lock.exists());
    assert!(!daemon_socket(&agent).exists());
}

/// ts: serve lifecycle identifies a live daemon by its recorded argv
#[tokio::test]
async fn serve_lifecycle_identifies_live_daemon_by_recorded_argv() {
    let dir = temp_dir();
    let (agent, env) = test_dirs(dir.path());
    let fixture = dir.path().join("fake-serve.mjs");
    fs::write(&fixture, "setInterval(() => {}, 1e9);").unwrap();
    let mut child = Command::new("node")
        .args([fixture.to_str().unwrap(), "serve"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let cpid = child.id();
    // Wait briefly for ps to report argv.
    tokio::time::sleep(Duration::from_millis(100)).await;
    fs::create_dir_all(agent.join("serve.lock")).unwrap();
    let cmdline = process_command_line(cpid as i32).unwrap();
    let argv: Vec<String> = cmdline.split_whitespace().map(ToOwned::to_owned).collect();
    atomic_json(&agent.join("serve.lock/owner.json"), &json!({ "pid": cpid, "argv": argv, "startedAt": 1 })).unwrap();
    fs::write(daemon_socket(&agent), "").unwrap();

    assert!(daemon_status(&agent, &env).unwrap().running);
    assert!(!recover_stale_serve_lease(&agent, &env).unwrap());
    let stopped = stop_daemon(&agent, Duration::from_secs(5), &env).await.unwrap();
    let _ignored = child.wait();
    assert!(stopped.stopped);
    assert!(!pid_alive(cpid as i32));
    assert!(!agent.join("serve.lock").exists());
}

async fn spawn_stuck_serve(agent: &Path, work_dir: &Path, detached: bool) -> (std::process::Child, u32, u32, u32) {
    let fixture = work_dir.join("stuck-serve.mjs");
    let pids_file = work_dir.join("pids.json");
    let lock_dir = agent.join("serve.lock");
    fs::create_dir_all(&lock_dir).unwrap();
    let script = format!(
        r#"import {{ spawn }} from "node:child_process";
import {{ writeFileSync, renameSync }} from "node:fs";
process.on("SIGTERM", () => {{}});
const helper = spawn(process.execPath, ["-e", "setInterval(() => {{}}, 1e9)"], {{ stdio: "ignore" }});
const mcp = spawn(process.execPath, ["-e", "process.on('SIGTERM', () => {{}}); setInterval(() => {{}}, 1e9);"], {{ stdio: "ignore", detached: true }});
writeFileSync({tmp}, JSON.stringify({{ helper: helper.pid, mcp: mcp.pid }}));
renameSync({tmp}, {dst});
setInterval(() => {{}}, 1e9);"#,
        tmp = serde_json::to_string(&work_dir.join("pids.json.tmp").to_string_lossy().to_string()).unwrap(),
        dst = serde_json::to_string(&pids_file.to_string_lossy().to_string()).unwrap(),
    );
    fs::write(&fixture, script).unwrap();
    // Spawn in its own process group using python3 os.setsid so tests can test detached vs foreground cleanly.
    let child = Command::new("python3")
        .args([
            "-c",
            "import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])",
            "node",
            fixture.to_str().unwrap(),
            "serve",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let cpid = child.id();
    for _ in 0..200 {
        if pids_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let started: Value = serde_json::from_str(&fs::read_to_string(&pids_file).unwrap()).unwrap();
    let helper_pid = started["helper"].as_u64().unwrap() as u32;
    let mcp_pid = started["mcp"].as_u64().unwrap() as u32;
    let cmdline = process_command_line(cpid as i32).unwrap();
    let argv: Vec<String> = cmdline.split_whitespace().map(ToOwned::to_owned).collect();
    let mut owner = json!({ "pid": cpid, "argv": argv, "startedAt": 1 });
    if detached {
        owner.as_object_mut().unwrap().insert("detached".into(), Value::Bool(true));
    }
    atomic_json(&lock_dir.join("owner.json"), &owner).unwrap();
    let mcp_start = list_observed_processes()
        .and_then(|list| list.into_iter().find(|p| p.pid == mcp_pid as i32).and_then(|p| p.start_id));
    // Write mcp-groups.json recording the MCP server's process group.
    atomic_json(
        &lock_dir.join("mcp-groups.json"),
        &json!({
            "pid": cpid,
            "groups": [mcp_pid],
            "groupRecords": [RecordedMcpGroup { pgid: mcp_pid as i32, leader_start_id: mcp_start, survivors: vec![] }]
        }),
    )
    .unwrap();
    let _ = record_serve_mcp_groups as fn(&Path) -> _;
    fs::write(daemon_socket(agent), "").unwrap();
    (child, cpid, helper_pid, mcp_pid)
}

async fn wait_until_stopped(pid: u32) -> bool {
    for _ in 0..200 {
        if !process_running_non_zombie(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    !process_running_non_zombie(pid)
}

/// ts: serve stop force-stops a background daemon stuck in shutdown along with its process group and MCP servers
#[tokio::test]
async fn serve_stop_force_stops_background_daemon_with_group_and_mcp_servers() {
    let dir = temp_dir();
    let (agent, env) = test_dirs(dir.path());
    let (mut child, pid, helper, mcp) = spawn_stuck_serve(&agent, dir.path(), true).await;
    // Reap child asynchronously once killed so it never sits as a zombie while `stop_daemon` polls `pid_alive`.
    let reaper = std::thread::spawn(move || {
        let _ignored = child.wait();
    });
    let res = stop_daemon(&agent, Duration::from_millis(500), &env).await.unwrap();
    let _ignored = reaper.join();
    assert!(res.stopped);
    assert_eq!(res.pid, pid as i32);
    assert_eq!(res.forced, Some(true));
    assert!(wait_until_stopped(pid).await);
    assert!(wait_until_stopped(helper).await, "daemon helper must not be orphaned");
    assert!(wait_until_stopped(mcp).await, "daemon MCP server must not be orphaned");
    assert!(!agent.join("serve.lock").exists());
}

/// ts: serve stop force-stops only the serve process and its MCP servers of a stuck foreground serve, sparing its shell job
#[tokio::test]
async fn serve_stop_force_stops_only_foreground_serve_and_mcp_sparing_shell_job() {
    let dir = temp_dir();
    let (agent, env) = test_dirs(dir.path());
    let (mut child, pid, helper, mcp) = spawn_stuck_serve(&agent, dir.path(), false).await;
    let reaper = std::thread::spawn(move || {
        let _ignored = child.wait();
    });
    let res = stop_daemon(&agent, Duration::from_millis(500), &env).await.unwrap();
    let _ignored = reaper.join();
    assert!(res.stopped);
    assert_eq!(res.pid, pid as i32);
    assert_eq!(res.forced, Some(true));
    assert!(wait_until_stopped(pid).await);
    assert!(wait_until_stopped(mcp).await, "serve MCP server must not be orphaned");
    assert!(process_running_non_zombie(helper), "process sharing foreground serve's group survives");
    assert!(!agent.join("serve.lock").exists());
    // Clean up surviving helper so test leaves no stray process.
    let _ignored = Command::new("kill").args(["-9", &helper.to_string()]).status();
}

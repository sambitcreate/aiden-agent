//! port-of: packages/cli/tests/serve-lifetime.test.mjs

use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock as _, EnvSnapshot, SystemClock, spawn_lock::SpawnLocked as _};
use aiden_server::serve_lifetime::{
    ExistingDirPolicy, ObservedProcess, RecordedMcpGroup, RecordedMcpGroupInput, RecordedMcpGroupSurvivor,
    ServeLifetime, ServeOwnerObservation, ServePhase, ServeStopDeadline, ServeStopStart, acquire_lease, atomic_json,
    daemon_socket, daemon_socket_limit_for_platform, decide_serve_stop_deadline, decide_serve_stop_start,
    ensure_private_directory, parse_recorded_mcp_groups, pid_alive, recorded_is_serve, remote_daemon_command,
    select_daemon_mcp_groups, stop_daemon,
};
use aiden_server::serve_startup::{
    ServeOptions, ServeTestHooks, cli_workspace_id, hooks_admin_command, serve, workspace_admin_command,
};
use regex::Regex;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use crate::support::{Sandbox, is_process_running, raw_socket_exchange, write_cli_wrapper};

/// ts: a stop that arrives during startup ends it there
#[tokio::test(flavor = "multi_thread")]
async fn stop_during_startup_ends_it_there() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let shutdown = CancellationToken::new();
    let cancel_on_bind = shutdown.clone();
    let ready = Arc::new(AtomicBool::new(false));
    let ready_flag = Arc::clone(&ready);
    serve(
        &box_env.agent_dir,
        shutdown,
        ServeOptions {
            remote: false,
            on_ready: Some(Arc::new(move || ready_flag.store(true, Ordering::SeqCst))),
            ..ServeOptions::default()
        }
        .with_test_hooks(ServeTestHooks {
            before_socket_bind: Some(Arc::new(move || cancel_on_bind.cancel())),
            ..ServeTestHooks::default()
        }),
        &box_env.env,
    )
    .await
    .unwrap();
    assert!(!ready.load(Ordering::SeqCst), "a cancelled startup never reports ready");
    assert!(!box_env.socket.exists());
    assert!(!box_env.lock.exists());
}

/// ts: a stop in the last step of startup still never reports ready
#[tokio::test(flavor = "multi_thread")]
async fn stop_in_last_step_of_startup_still_never_reports_ready() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let shutdown = CancellationToken::new();
    let cancel_on_log = shutdown.clone();
    let ready = Arc::new(AtomicBool::new(false));
    let ready_flag = Arc::clone(&ready);
    serve(
        &box_env.agent_dir,
        shutdown,
        ServeOptions {
            remote: false,
            on_ready: Some(Arc::new(move || ready_flag.store(true, Ordering::SeqCst))),
            stderr: Arc::new(move |chunk| {
                if chunk.contains("listening at") {
                    cancel_on_log.cancel();
                }
            }),
            ..ServeOptions::default()
        },
        &box_env.env,
    )
    .await
    .unwrap();
    assert!(!ready.load(Ordering::SeqCst));
    assert!(!box_env.lock.exists());
}

/// ts: a stopped server leaves nothing behind and a new one takes over at once
#[tokio::test(flavor = "multi_thread")]
async fn stopped_server_leaves_nothing_behind_and_new_one_takes_over() {
    let mut box_env = Sandbox::new("aiden-serve-life-");
    box_env.stop_server_on_drop();
    let started = box_env.run_cli(&["serve", "--daemon", "--no-remote"], None);
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    let first: Value = serde_json::from_str(&fs::read_to_string(box_env.lock.join("owner.json")).unwrap()).unwrap();

    let stopped = box_env.run_cli(&["serve", "stop"], None);
    assert!(stopped.status.success(), "{}", String::from_utf8_lossy(&stopped.stderr));
    assert!(!box_env.lock.exists());
    assert!(!box_env.socket.exists());

    let again = box_env.run_cli(&["serve", "--daemon", "--no-remote"], None);
    assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stderr));
    let second: Value = serde_json::from_str(&fs::read_to_string(box_env.lock.join("owner.json")).unwrap()).unwrap();
    assert_ne!(second["pid"], first["pid"]);
    assert_ne!(second["token"], first["token"]);
}

/// ts: a second server is refused while the first holds the lease, and the first is unharmed
#[tokio::test(flavor = "multi_thread")]
async fn second_server_refused_while_first_holds_lease_and_first_is_unharmed() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let mut server = box_env.start_foreground(&["serve", "--no-remote"], None, "listening at").await;
    let second = box_env.run_cli(&["serve", "--no-remote"], None);
    assert!(!second.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("Another Aiden process owns"), "stderr={stderr}");

    let reply = raw_socket_exchange(&box_env.socket, &[b"{\"command\":\"serve\",\"args\":[\"status\"]}\n"]);
    let parsed: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(parsed["result"]["remote"]["on"], json!(false));

    server.send_sigterm();
    let status = server.wait_exit().await;
    assert_eq!(status.code(), Some(0), "stderr={}", server.stderr());
}

/// ts: a failed startup releases its lease and the next start succeeds
#[tokio::test(flavor = "multi_thread")]
async fn failed_startup_releases_lease_and_next_start_succeeds() {
    let box_env = Sandbox::new("aiden-serve-life-");
    // A directory at the socket path cannot be bound, so startup fails after the lease is taken.
    fs::create_dir_all(box_env.socket.join("occupied")).unwrap();
    let failed = box_env.run_cli(&["serve", "--no-remote"], None);
    assert!(!failed.status.success());
    assert!(!box_env.lock.exists(), "the lease went with the failed start");

    fs::remove_dir_all(&box_env.socket).unwrap();
    let mut server = box_env.start_foreground(&["serve", "--no-remote"], None, "listening at").await;
    server.send_sigterm();
    let status = server.wait_exit().await;
    assert_eq!(status.code(), Some(0), "stderr={}", server.stderr());
}

/// ts: a data directory too deep for a Unix socket is refused up front with the limit and the fix
#[tokio::test(flavor = "multi_thread")]
async fn data_directory_too_deep_for_unix_socket_refused_up_front() {
    let root = tempfile::Builder::new().prefix("aiden-serve-long-").tempdir().unwrap();
    let limit = daemon_socket_limit_for_platform(if cfg!(target_os = "macos") { "darwin" } else { "linux" }).unwrap();
    let base_len = root.path().join("serve.sock").as_os_str().as_encoded_bytes().len();
    let padding = limit + 1 - base_len - 1;
    let agent_dir = root.path().join("d".repeat(padding));
    let home = root.path().join("home");
    fs::create_dir_all(&agent_dir).unwrap();
    fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(&home).unwrap();
    assert_eq!(daemon_socket(&agent_dir).as_os_str().as_encoded_bytes().len(), limit + 1);

    let wrapper = write_cli_wrapper(&root.path().join("aiden-test-cli"));
    let base_env = EnvSnapshot::capture_all();
    let make_env = |dir: &Path| {
        let mut pairs: Vec<(String, String)> = base_env
            .iter()
            .filter(|(k, _)| !matches!(*k, "HOME" | "AIDEN_CODING_AGENT_DIR" | "PI_OFFLINE"))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        pairs.push(("HOME".to_owned(), home.to_string_lossy().into_owned()));
        pairs.push(("AIDEN_CODING_AGENT_DIR".to_owned(), dir.to_string_lossy().into_owned()));
        pairs.push(("PI_OFFLINE".to_owned(), "1".to_owned()));
        EnvSnapshot::from_pairs(pairs)
    };

    let over_env = make_env(&agent_dir);
    for args in [&["serve", "--no-remote"][..], &["serve", "--daemon", "--no-remote"][..]] {
        let mut cmd = Command::new(&wrapper);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).env_clear();
        for (k, v) in over_env.iter() {
            cmd.env(k, v);
        }
        let refused = cmd.spawn_locked().unwrap().wait_with_output().unwrap();
        assert!(!refused.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains(&format!("{} bytes, over the {limit}-byte limit", limit + 1)), "{stderr}");
        assert!(stderr.contains("AIDEN_CODING_AGENT_DIR"), "{stderr}");
        assert!(!agent_dir.join("serve.lock").exists());
        assert!(!daemon_socket(&agent_dir).exists());
    }

    // At the exact limit the server starts.
    let fits = root.path().join("d".repeat(padding - 1));
    fs::create_dir_all(&fits).unwrap();
    fs::set_permissions(&fits, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(daemon_socket(&fits).as_os_str().as_encoded_bytes().len(), limit);
    let fits_env = make_env(&fits);
    let mut cmd = Command::new(&wrapper);
    cmd.args(["serve", "--no-remote"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).env_clear();
    for (k, v) in fits_env.iter() {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn_locked().unwrap();
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let buf_clone = Arc::clone(&stderr_buf);
    let mut err_pipe = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        let mut tmp = [0u8; 4096];
        while let Ok(n) = err_pipe.read(&mut tmp) {
            if n == 0 {
                break;
            }
            buf_clone.lock().unwrap_or_else(PoisonError::into_inner).push_str(&String::from_utf8_lossy(&tmp[..n]));
        }
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if stderr_buf.lock().unwrap_or_else(PoisonError::into_inner).contains("listening at") {
            break;
        }
        assert!(Instant::now() < deadline, "server at limit did not start");
        sleep(Duration::from_millis(25)).await;
    }
    if let Some(pid) = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()) {
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).ok();
    }
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
}

/// ts: a Bots file argument is read from the caller's directory, not the server's
#[tokio::test(flavor = "multi_thread")]
async fn bots_file_argument_read_from_callers_directory_not_servers() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let mut server = box_env.start_foreground(&["serve", "--no-remote"], Some(Path::new("/")), "listening at").await;
    let work = box_env.root_path.join("work");
    fs::create_dir_all(&work).unwrap();
    fs::write(
        work.join("rel.json"),
        serde_json::to_string(&json!({
            "bot": {
                "name": "Rel",
                "instructions": "Hi",
                "avatar": { "version": 1, "shape": "wisp", "color": "lilac" }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let missing = box_env.run_cli(&["bots", "create", "missing.json"], Some(&work));
    assert!(!missing.status.success());
    let missing_err = String::from_utf8_lossy(&missing.stderr);
    let canonical_work = fs::canonicalize(&work).unwrap_or_else(|_| work.clone());
    assert!(
        missing_err.contains(&format!("No file at {}", work.join("missing.json").display()))
            || missing_err.contains(&format!("No file at {}", canonical_work.join("missing.json").display())),
        "stderr={missing_err}"
    );

    let created = box_env.run_cli(&["bots", "create", "rel.json"], Some(&work));
    assert!(!created.status.success());
    let created_err = String::from_utf8_lossy(&created.stderr);
    assert!(!created_err.contains("No file at"), "stderr={created_err}");
    assert!(created_err.contains("requires an available provider and model"), "stderr={created_err}");

    server.send_sigterm();
    let status = server.wait_exit().await;
    assert_eq!(status.code(), Some(0), "stderr={}", server.stderr());
}

/// ts: an idle or half-sent control client does not hold up shutdown
#[tokio::test(flavor = "multi_thread")]
async fn idle_or_half_sent_control_client_does_not_hold_up_shutdown() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let mut server = box_env.start_foreground(&["serve", "--no-remote"], None, "listening at").await;
    let _idle = StdUnixStream::connect(&box_env.socket).unwrap();
    let mut partial = StdUnixStream::connect(&box_env.socket).unwrap();
    partial.write_all(b"{\"command\":\"serve\"").unwrap();
    sleep(Duration::from_millis(50)).await;

    server.send_sigterm();
    let status = server.wait_exit().await;
    assert_eq!(status.code(), Some(0), "stderr={}", server.stderr());
    assert!(!box_env.socket.exists());
    assert!(!box_env.lock.exists());
}

/// ts: the control socket answers one framed request per connection and refuses malformed ones
#[tokio::test(flavor = "multi_thread")]
async fn control_socket_answers_one_framed_request_and_refuses_malformed() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let _server = box_env.start_foreground(&["serve", "--no-remote"], None, "listening at").await;

    // Socket permissions are 0600.
    let mode = fs::metadata(&box_env.socket).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let status = "{\"command\":\"serve\",\"args\":[\"status\"]}\n";
    let fragmented = raw_socket_exchange(&box_env.socket, &[&status.as_bytes()[..5], &status.as_bytes()[5..]]);
    assert_eq!(serde_json::from_str::<Value>(&fragmented).unwrap(), json!({ "result": { "remote": { "on": false } } }));

    let doubled = format!("{status}{status}");
    let double_reply = raw_socket_exchange(&box_env.socket, &[doubled.as_bytes()]);
    assert_eq!(
        serde_json::from_str::<Value>(&double_reply).unwrap(),
        json!({ "result": { "remote": { "on": false } } })
    );

    assert!(raw_socket_exchange(&box_env.socket, &[b"not json\n"]).contains("\"error\""));
    assert!(
        raw_socket_exchange(&box_env.socket, &[b"{\"command\":\"shell\",\"args\":[]}\n"])
            .contains("Invalid daemon command")
    );
    assert!(
        raw_socket_exchange(&box_env.socket, &[b"{\"command\":\"serve\",\"args\":[1]}\n"])
            .contains("Invalid daemon command")
    );
    assert!(
        raw_socket_exchange(&box_env.socket, &[b"{\"command\":\"remote\",\"args\":[\"status\"]}\n"])
            .contains("Remote is off")
    );

    // The ceiling is on the frame: trailing bytes after the newline do not push it over 64 KiB.
    let full = format!("{}\n", json!({ "command": "serve", "args": ["status"], "padding": "x".repeat(65_000) }));
    let mut stream = UnixStream::connect(&box_env.socket).await.unwrap();
    stream.write_all(&full.as_bytes()[..60_000]).await.unwrap();
    sleep(Duration::from_millis(100)).await;
    let mut rest = full.as_bytes()[60_000..].to_vec();
    rest.extend_from_slice(&vec![b'y'; 10_000]);
    drop(stream.write_all(&rest).await);
    let mut fits_reply = Vec::new();
    stream.read_to_end(&mut fits_reply).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&fits_reply).unwrap(),
        json!({ "result": { "remote": { "on": false } } })
    );

    // Oversized frame with no newline is cut off with no reply.
    assert_eq!(raw_socket_exchange(&box_env.socket, &[&vec![b'x'; 70_000]]), "");
    let still_ok = raw_socket_exchange(&box_env.socket, &[status.as_bytes()]);
    assert_eq!(serde_json::from_str::<Value>(&still_ok).unwrap(), json!({ "result": { "remote": { "on": false } } }));
}

/// ts: the running daemon answers hook commands over its control socket
#[tokio::test(flavor = "multi_thread")]
async fn running_daemon_answers_hook_commands_over_control_socket() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let shutdown = CancellationToken::new();
    let (ready_tx, ready_rx) = oneshot::channel();
    let ready_tx = Arc::new(Mutex::new(Some(ready_tx)));
    let agent_dir = box_env.agent_dir.clone();
    let env = box_env.env.clone();
    let serve_shutdown = shutdown.clone();
    let serving = tokio::spawn(async move {
        serve(
            &agent_dir,
            serve_shutdown,
            ServeOptions {
                remote: false,
                on_ready: Some(Arc::new(move || {
                    if let Some(tx) = ready_tx.lock().unwrap_or_else(PoisonError::into_inner).take() {
                        tx.send(()).ok();
                    }
                })),
                ..ServeOptions::default()
            },
            &env,
        )
        .await
    });
    ready_rx.await.unwrap();

    fs::create_dir_all(box_env.agent_dir.join(".aiden")).unwrap();
    fs::write(
        box_env.agent_dir.join(".aiden").join("hooks.json"),
        serde_json::to_string(&json!({
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "true" }] }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    remote_daemon_command(
        &box_env.agent_dir,
        "workspace",
        &["add".to_owned(), box_env.agent_dir.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();

    let listed = remote_daemon_command(&box_env.agent_dir, "hooks", &["list".to_owned()], &box_env.env).await.unwrap();
    let hooks = listed["hooks"].as_array().unwrap();
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0]["status"], json!("waiting-for-approval"));

    let id = hooks[0]["id"].as_str().unwrap().to_owned();
    let digest = hooks[0]["digest"].as_str().unwrap().to_owned();
    let approved =
        hooks_admin_command(&box_env.agent_dir, &["approve".to_owned(), id, digest], true, &box_env.env).await.unwrap();
    assert_eq!(approved["status"], json!("active"));

    let bad =
        remote_daemon_command(&box_env.agent_dir, "hooks", &["nonsense".to_owned()], &box_env.env).await.unwrap_err();
    assert!(Regex::new(r"(?i)usage").unwrap().is_match(&bad.message), "{}", bad.message);

    shutdown.cancel();
    serving.await.unwrap().unwrap();
}

/// ts: shutdown keeps the lease until a running control command has answered
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_keeps_lease_until_running_control_command_has_answered() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let shutdown = CancellationToken::new();
    let (ready_tx, ready_rx) = oneshot::channel();
    let ready_tx = Arc::new(Mutex::new(Some(ready_tx)));
    let (reached_tx, reached_rx) = oneshot::channel();
    let reached_tx = Arc::new(Mutex::new(Some(reached_tx)));
    let (held_tx, held_rx) = oneshot::channel::<()>();
    let held_rx = Arc::new(tokio::sync::Mutex::new(Some(held_rx)));

    let agent_dir = box_env.agent_dir.clone();
    let env = box_env.env.clone();
    let serve_shutdown = shutdown.clone();
    let released = Arc::new(AtomicBool::new(false));
    let released_flag = Arc::clone(&released);
    let serving = tokio::spawn(async move {
        let res = serve(
            &agent_dir,
            serve_shutdown,
            ServeOptions {
                remote: false,
                on_ready: Some(Arc::new(move || {
                    if let Some(tx) = ready_tx.lock().unwrap_or_else(PoisonError::into_inner).take() {
                        tx.send(()).ok();
                    }
                })),
                ..ServeOptions::default()
            }
            .with_test_hooks(ServeTestHooks {
                before_workspace_mutation: Some(Arc::new(move |_| {
                    let reached_tx = Arc::clone(&reached_tx);
                    let held_rx = Arc::clone(&held_rx);
                    Box::pin(async move {
                        if let Some(tx) = reached_tx.lock().unwrap_or_else(PoisonError::into_inner).take() {
                            tx.send(()).ok();
                        }
                        if let Some(rx) = held_rx.lock().await.take() {
                            rx.await.ok();
                        }
                    })
                })),
                ..ServeTestHooks::default()
            }),
            &env,
        )
        .await;
        released_flag.store(true, Ordering::SeqCst);
        res
    });
    ready_rx.await.unwrap();

    let workspace = remote_daemon_command(
        &box_env.agent_dir,
        "workspace",
        &["add".to_owned(), box_env.agent_dir.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    let ws_id = workspace["id"].as_str().unwrap().to_owned();

    let cmd_dir = box_env.agent_dir.clone();
    let cmd_env = box_env.env.clone();
    let answer_task = tokio::spawn(async move {
        remote_daemon_command(&cmd_dir, "workspace", &["access".to_owned(), ws_id, "none".to_owned()], &cmd_env).await
    });

    reached_rx.await.unwrap();
    shutdown.cancel();
    sleep(Duration::from_millis(300)).await;
    assert!(!released.load(Ordering::SeqCst), "the command is still changing state");
    assert!(box_env.lock.exists());

    held_tx.send(()).ok();
    let answer = answer_task.await.unwrap().unwrap();
    assert_eq!(answer["access"], json!("none"), "client hears how its command ended");
    serving.await.unwrap().unwrap();
    assert!(!box_env.lock.exists());
    assert!(!box_env.socket.exists());
}

/// ts: shutdown delivers the whole reply to a client that reads it slowly
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_delivers_whole_reply_to_slow_reading_client() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let shutdown = CancellationToken::new();
    let (ready_tx, ready_rx) = oneshot::channel();
    let ready_tx = Arc::new(Mutex::new(Some(ready_tx)));
    let agent_dir = box_env.agent_dir.clone();
    let env = box_env.env.clone();
    let serve_shutdown = shutdown.clone();
    let serving = tokio::spawn(async move {
        serve(
            &agent_dir,
            serve_shutdown,
            ServeOptions {
                remote: false,
                on_ready: Some(Arc::new(move || {
                    if let Some(tx) = ready_tx.lock().unwrap_or_else(PoisonError::into_inner).take() {
                        tx.send(()).ok();
                    }
                })),
                ..ServeOptions::default()
            },
            &env,
        )
        .await
    });
    ready_rx.await.unwrap();

    let workspace = remote_daemon_command(
        &box_env.agent_dir,
        "workspace",
        &["add".to_owned(), box_env.agent_dir.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    let input = box_env.agent_dir.join("input.json");
    fs::write(
        &input,
        serde_json::to_string(&json!({
            "name": "Large",
            "mode": "llm",
            "cron": "0 9 * * *",
            "timezone": "UTC",
            "prompt": "Review",
            "permission": "read-only",
            "enabled": false,
            "workspaceId": workspace["id"]
        }))
        .unwrap(),
    )
    .unwrap();
    remote_daemon_command(
        &box_env.agent_dir,
        "schedule",
        &["save".to_owned(), input.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();

    // Rewrite schedules.json with a 4 MiB prompt (far more than Unix socket buffer).
    let file = box_env.agent_dir.join("schedules.json");
    let mut stored: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    stored["tasks"][0]["prompt"] = json!("x".repeat(4 * 1024 * 1024));
    atomic_json(&file, &stored).unwrap();

    let mut client = UnixStream::connect(&box_env.socket).await.unwrap();
    client.write_all(b"{\"command\":\"schedule\",\"args\":[\"list\"]}\n").await.unwrap();
    sleep(Duration::from_millis(300)).await;
    shutdown.cancel();
    sleep(Duration::from_millis(300)).await;

    let mut reply_bytes = Vec::new();
    client.read_to_end(&mut reply_bytes).await.unwrap();
    let parsed: Value = serde_json::from_slice(&reply_bytes).unwrap();
    assert_eq!(parsed["result"][0]["prompt"].as_str().unwrap().len(), 4 * 1024 * 1024);

    serving.await.unwrap().unwrap();
    assert!(!box_env.lock.exists());
}

/// ts: serve phases only move forward and draining waits for every accepted command
#[tokio::test]
async fn serve_phases_only_move_forward_and_draining_waits_for_every_accepted_command() {
    let lifetime = ServeLifetime::new();
    assert!(lifetime.accepts_commands(), "commands are answered while services start");
    lifetime.mark_serving();
    assert_eq!(lifetime.phase(), ServePhase::Serving);

    let (first_tx, first_rx) = oneshot::channel::<Result<(), &'static str>>();
    let (second_tx, second_rx) = oneshot::channel::<()>();
    lifetime.track(async move {
        first_rx.await.ok();
    });
    lifetime.track(async move {
        second_rx.await.ok();
    });

    lifetime.begin_drain();
    assert!(!lifetime.accepts_commands());
    lifetime.mark_serving();
    assert_eq!(lifetime.phase(), ServePhase::Draining, "a late ready report cannot reopen the socket");

    let settled = Arc::new(AtomicBool::new(false));
    let settled_flag = Arc::clone(&settled);
    let settle_lifetime = lifetime.clone();
    let settling = tokio::spawn(async move {
        settle_lifetime.settle_commands().await;
        settled_flag.store(true, Ordering::SeqCst);
    });

    first_tx.send(Err("answered already")).ok();
    tokio::task::yield_now().await;
    sleep(Duration::from_millis(20)).await;
    assert!(!settled.load(Ordering::SeqCst));

    second_tx.send(()).ok();
    settling.await.unwrap();
    assert!(settled.load(Ordering::SeqCst));
}

/// ts: a daemon PID that stops being ours before the stop deadline is never killed or blamed
#[tokio::test(flavor = "multi_thread")]
async fn daemon_pid_that_stops_being_ours_before_deadline_is_never_killed_or_blamed() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let script = box_env.agent_dir.join("becomes-foreign.sh");
    fs::write(&script, "trap '' TERM\nsleep 0.5\nexec sleep 30\n").unwrap();
    let mut child = Command::new("/bin/sh")
        .args([script.to_string_lossy().as_ref(), "serve"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_locked()
        .unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    fs::create_dir_all(&box_env.lock).unwrap();
    fs::set_permissions(&box_env.lock, fs::Permissions::from_mode(0o700)).unwrap();
    atomic_json(
        &box_env.lock.join("owner.json"),
        &json!({
            "pid": pid,
            "argv": ["/bin/sh", script.to_string_lossy(), "serve"],
            "startedAt": 1,
            "token": "legacy"
        }),
    )
    .unwrap();
    sleep(Duration::from_millis(150)).await;

    let res = stop_daemon(&box_env.agent_dir, Duration::from_secs(1), &box_env.env).await;
    let alive_after = child.try_wait().unwrap().is_none();
    drop(child.kill());
    drop(child.wait());

    let stopped = res.unwrap();
    assert!(stopped.stopped);
    assert_eq!(stopped.pid, pid);
    assert_eq!(stopped.forced, None);
    assert!(alive_after, "the unrelated process was left alone");
    assert!(!box_env.lock.exists(), "its stale lease is gone");
}

/// ts: a stop that cannot confirm its owner at the deadline signals nothing and advises no kill
#[tokio::test(flavor = "multi_thread")]
async fn stop_that_cannot_confirm_owner_at_deadline_signals_nothing_and_advises_no_kill() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let script = box_env.agent_dir.join("becomes-command.sh");
    let entry = box_env.agent_dir.join("entry.sh");
    let runtime_bin = box_env.agent_dir.join("aiden");
    symlink("/bin/sh", &runtime_bin).unwrap();
    fs::write(&entry, "sleep 30\n").unwrap();
    fs::write(
        &script,
        format!("trap '' TERM\nsleep 0.5\nexec \"{}\" \"{}\" schedule\n", runtime_bin.display(), entry.display()),
    )
    .unwrap();

    let mut child = Command::new("/bin/sh")
        .args([script.to_string_lossy().as_ref(), "serve"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_locked()
        .unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    fs::create_dir_all(&box_env.lock).unwrap();
    fs::set_permissions(&box_env.lock, fs::Permissions::from_mode(0o700)).unwrap();
    atomic_json(
        &box_env.lock.join("owner.json"),
        &json!({
            "pid": pid,
            "argv": ["/bin/sh", script.to_string_lossy(), "serve"],
            "startedAt": 1,
            "token": "legacy"
        }),
    )
    .unwrap();

    let mut pairs: Vec<(String, String)> = box_env.env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    pairs.push(("AIDEN_CLI_ENTRY".to_owned(), entry.to_string_lossy().into_owned()));
    let env_with_entry = EnvSnapshot::from_pairs(pairs);

    sleep(Duration::from_millis(150)).await;
    let res = stop_daemon(&box_env.agent_dir, Duration::from_secs(1), &env_with_entry).await;
    let alive_after = child.try_wait().unwrap().is_none();
    drop(child.kill());
    drop(child.wait());

    let err = res.unwrap_err();
    assert!(Regex::new(r"(?i)could not confirm").unwrap().is_match(&err), "err={err}");
    assert!(!err.contains("kill"), "err must not advise kill: {err}");
    assert!(alive_after, "the process was left alone");
    assert!(box_env.lock.exists(), "its lease is not ours to clear");
}

/// ts: stop signals only a verified daemon, at the start and at the deadline
#[test]
fn stop_signals_only_verified_daemon_at_start_and_at_deadline() {
    assert_eq!(decide_serve_stop_start(ServeOwnerObservation::Daemon), ServeStopStart::Signal);
    for owner in [ServeOwnerObservation::Gone, ServeOwnerObservation::Foreign] {
        assert_eq!(decide_serve_stop_start(owner), ServeStopStart::ClearStale);
    }
    assert_eq!(decide_serve_stop_start(ServeOwnerObservation::Aiden), ServeStopStart::RefuseAiden);
    assert_eq!(decide_serve_stop_start(ServeOwnerObservation::Unknown), ServeStopStart::RefuseUnverified);

    assert_eq!(decide_serve_stop_deadline(ServeOwnerObservation::Daemon, true), ServeStopDeadline::Force);
    assert_eq!(
        decide_serve_stop_deadline(ServeOwnerObservation::Daemon, false),
        ServeStopDeadline::Stopped,
        "a replacement daemon is not the one asked to stop"
    );
    for owner in [ServeOwnerObservation::Gone, ServeOwnerObservation::Foreign] {
        assert_eq!(decide_serve_stop_deadline(owner, true), ServeStopDeadline::ClearStale);
    }
    for owner in [ServeOwnerObservation::Aiden, ServeOwnerObservation::Unknown] {
        assert_eq!(decide_serve_stop_deadline(owner, true), ServeStopDeadline::Unconfirmed);
    }
}

/// ts: two daemon starts cannot both spawn
#[tokio::test(flavor = "multi_thread")]
async fn two_daemon_starts_cannot_both_spawn() {
    let mut box_env = Sandbox::new("aiden-serve-life-");
    box_env.stop_server_on_drop();
    let mut start_lease = acquire_lease(&box_env.agent_dir.join("serve-start"), false, None).unwrap();
    let refused = box_env.run_cli(&["serve", "--daemon", "--no-remote"], None);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("Another daemon start is already in progress"), "stderr={stderr}");
    start_lease.release();
    assert!(!box_env.lock.exists(), "the refused start spawned nothing");

    let first = box_env.run_cli(&["serve", "--daemon", "--no-remote"], None);
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    let again = box_env.run_cli(&["serve", "--daemon", "--no-remote"], None);
    assert!(!again.status.success());
    let again_err = String::from_utf8_lossy(&again.stderr);
    assert!(again_err.contains("already running"), "stderr={again_err}");
}

async fn start_raw_fake_daemon<F, Fut>(handler: F) -> Sandbox
where
    F: Fn(UnixStream) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let box_env = Sandbox::new("aiden-serve-raw-");
    let listener = UnixListener::bind(&box_env.socket).unwrap();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                h(stream).await;
            });
        }
    });
    box_env
}

/// ts: the command client settles once for every way a daemon can answer
#[tokio::test(flavor = "multi_thread")]
async fn command_client_settles_once_for_every_way_daemon_can_answer() {
    let status_args = vec!["status".to_owned()];

    let ok_box = start_raw_fake_daemon(|mut s| async move {
        let mut buf = [0u8; 256];
        drop(s.read(&mut buf).await);
        drop(s.write_all(b"{\"result\":{\"ok\":true}}\n").await);
    })
    .await;
    assert_eq!(
        remote_daemon_command(&ok_box.agent_dir, "serve", &status_args, &ok_box.env).await.unwrap(),
        json!({ "ok": true })
    );

    let err_box = start_raw_fake_daemon(|mut s| async move {
        let mut buf = [0u8; 256];
        drop(s.read(&mut buf).await);
        drop(s.write_all(b"{\"error\":\"Refused.\"}\n").await);
    })
    .await;
    assert!(
        remote_daemon_command(&err_box.agent_dir, "serve", &status_args, &err_box.env)
            .await
            .unwrap_err()
            .message
            .contains("Refused.")
    );

    let empty_box = start_raw_fake_daemon(|mut s| async move {
        let mut buf = [0u8; 256];
        drop(s.read(&mut buf).await);
    })
    .await;
    assert!(
        remote_daemon_command(&empty_box.agent_dir, "serve", &status_args, &empty_box.env)
            .await
            .unwrap_err()
            .message
            .contains("closed without a response")
    );

    let partial_box = start_raw_fake_daemon(|mut s| async move {
        let mut buf = [0u8; 256];
        drop(s.read(&mut buf).await);
        drop(s.write_all(b"{\"partial\"").await);
    })
    .await;
    assert!(
        remote_daemon_command(&partial_box.agent_dir, "serve", &status_args, &partial_box.env)
            .await
            .unwrap_err()
            .message
            .contains("closed without a response")
    );

    let bad_json_box = start_raw_fake_daemon(|mut s| async move {
        let mut buf = [0u8; 256];
        drop(s.read(&mut buf).await);
        drop(s.write_all(b"not json\n").await);
    })
    .await;
    assert!(
        remote_daemon_command(&bad_json_box.agent_dir, "serve", &status_args, &bad_json_box.env)
            .await
            .unwrap_err()
            .is_syntax_error
    );

    let huge_box = start_raw_fake_daemon(|mut s| async move {
        let mut buf = [0u8; 256];
        drop(s.read(&mut buf).await);
        drop(s.write_all(&vec![b'x'; 9 * 1024 * 1024]).await);
    })
    .await;
    assert!(
        remote_daemon_command(&huge_box.agent_dir, "serve", &status_args, &huge_box.env)
            .await
            .unwrap_err()
            .message
            .contains("too large")
    );

    // The ceiling holds even when the chunk that crosses it also completes the frame.
    let oversized = serde_json::to_string(&json!({ "result": "x".repeat(8 * 1024 * 1024 - 8) })).unwrap();
    let oversized_bytes = Arc::new(oversized.into_bytes());
    let crossing_box = start_raw_fake_daemon(move |mut s| {
        let data = Arc::clone(&oversized_bytes);
        async move {
            let mut buf = [0u8; 256];
            drop(s.read(&mut buf).await);
            let split = data.len() - 16;
            drop(s.write_all(&data[..split]).await);
            sleep(Duration::from_millis(50)).await;
            drop(s.write_all(&data[split..]).await);
            drop(s.write_all(b"\n").await);
        }
    })
    .await;
    assert!(
        remote_daemon_command(&crossing_box.agent_dir, "serve", &status_args, &crossing_box.env)
            .await
            .unwrap_err()
            .message
            .contains("too large")
    );

    // The ceiling is on the frame, so bytes after a reply that fits cannot push it over.
    let fits_len = 8 * 1024 * 1024 - 64;
    let framed = serde_json::to_string(&json!({ "result": "x".repeat(fits_len) })).unwrap();
    let framed_bytes = Arc::new(framed.into_bytes());
    let padded_box = start_raw_fake_daemon(move |mut s| {
        let data = Arc::clone(&framed_bytes);
        async move {
            let mut buf = [0u8; 256];
            drop(s.read(&mut buf).await);
            let split = data.len() - 16;
            drop(s.write_all(&data[..split]).await);
            sleep(Duration::from_millis(50)).await;
            let mut tail = data[split..].to_vec();
            tail.push(b'\n');
            tail.extend_from_slice(&vec![b'y'; 1024]);
            drop(s.write_all(&tail).await);
        }
    })
    .await;
    let padded_res =
        remote_daemon_command(&padded_box.agent_dir, "serve", &status_args, &padded_box.env).await.unwrap();
    assert_eq!(padded_res.as_str().unwrap().len(), fits_len);

    // Once the first frame settles the command, a peer that keeps writing is cut off.
    let (closed_tx, closed_rx) = oneshot::channel();
    let closed_tx = Arc::new(Mutex::new(Some(closed_tx)));
    let talkative_box = start_raw_fake_daemon(move |mut s| {
        let closed_tx = Arc::clone(&closed_tx);
        async move {
            let mut buf = [0u8; 256];
            drop(s.read(&mut buf).await);
            drop(s.write_all(b"{\"result\":\"ok\"}\n").await);
            loop {
                sleep(Duration::from_millis(5)).await;
                if s.write_all(&vec![b'y'; 1024]).await.is_err() {
                    if let Some(tx) = closed_tx.lock().unwrap_or_else(PoisonError::into_inner).take() {
                        tx.send("closed").ok();
                    }
                    break;
                }
            }
        }
    })
    .await;
    assert_eq!(
        remote_daemon_command(&talkative_box.agent_dir, "serve", &status_args, &talkative_box.env).await.unwrap(),
        json!("ok")
    );
    let closed = tokio::time::timeout(Duration::from_secs(1), closed_rx).await.unwrap().unwrap();
    assert_eq!(closed, "closed");

    // Trailing bytes after the newline do not turn the first frame into an error.
    let trailing_box = start_raw_fake_daemon(|mut s| async move {
        let mut buf = [0u8; 256];
        drop(s.read(&mut buf).await);
        drop(s.write_all(b"{\"result\":\"ok\"}\nleftover").await);
    })
    .await;
    assert_eq!(
        remote_daemon_command(&trailing_box.agent_dir, "serve", &status_args, &trailing_box.env).await.unwrap(),
        json!("ok")
    );

    // Missing socket reports ENOENT + "not running".
    let missing_box = Sandbox::new("aiden-serve-missing-");
    let err = remote_daemon_command(&missing_box.agent_dir, "serve", &status_args, &missing_box.env).await.unwrap_err();
    assert_eq!(err.code.as_deref(), Some("ENOENT"));
    assert!(err.message.contains("not running"), "{}", err.message);
}

/// ts: selectDaemonMcpGroups requires incarnation proof for leaderless groups and refuses stale PGID reuse
#[test]
fn select_daemon_mcp_groups_requires_incarnation_proof_and_refuses_stale_pgid_reuse() {
    let daemon_pid = 500;
    let proc = |pid: i32, ppid: i32, pgid: i32, uid: u32, zombie: bool, start_id: Option<&str>| ObservedProcess {
        pid,
        ppid,
        pgid,
        uid: Some(uid),
        zombie,
        start_id: start_id.map(str::to_owned),
    };
    let processes = vec![
        proc(daemon_pid, 400, 400, 1000, false, Some("proc:50")),
        // Direct child wrapper still alive.
        proc(601, daemon_pid, 601, 1000, false, Some("proc:100")),
        // Orphaned grandchild whose wrapper (602) exited and was reaped; matches recorded survivor incarnation.
        proc(612, 1, 602, 1000, false, Some("proc:110")),
        // Orphaned survivor (622) turned zombie while its child (623) still runs in group 620.
        proc(622, 1, 620, 1000, true, Some("proc:115")),
        proc(623, 622, 620, 1000, false, Some("proc:116")),
        // Recycled leader PID (603) now owned by unrelated parent (777).
        proc(603, 777, 603, 1000, false, Some("proc:120")),
        proc(613, 603, 603, 1000, false, Some("proc:121")),
        // Leaderless group with only a zombie left.
        proc(614, 1, 604, 1000, true, Some("proc:130")),
        // Leaderless group whose live member belongs to another user.
        proc(615, 1, 605, 2000, false, Some("proc:140")),
        // Stale bare PGID (606) with no survivor incarnation proof.
        proc(616, 1, 606, 1000, false, Some("proc:200")),
        // Stale PGID (607) whose original survivor (617) exited; unrelated wrapper reused PGID 607.
        proc(717, 1, 607, 1000, false, Some("proc:210")),
        // Stale PGID (608) where both PGID 608 and survivor PID 618 were reused with a newer startId.
        proc(618, 1, 608, 1000, false, Some("proc:220")),
        // Leaderless group (609) whose live member has no observable startId.
        proc(619, 1, 609, 1000, false, None),
        // Direct child whose leaderStartId mismatches recorded leader incarnation.
        proc(610, daemon_pid, 610, 1000, false, Some("proc:230")),
        // Unrelated process sharing foreground daemon's shell process group (400).
        proc(401, 400, 400, 1000, false, Some("proc:40")),
    ];
    let rec = |pgid: i32, leader_start_id: &str, survivors: &[(i32, &str)]| {
        RecordedMcpGroupInput::Record(RecordedMcpGroup {
            pgid,
            leader_start_id: Some(leader_start_id.to_owned()),
            survivors: survivors
                .iter()
                .map(|(pid, sid)| RecordedMcpGroupSurvivor { pid: *pid, start_id: (*sid).to_owned() })
                .collect(),
        })
    };
    let recorded = vec![
        rec(601, "proc:100", &[]),
        rec(602, "proc:105", &[(612, "proc:110")]),
        rec(620, "proc:114", &[(622, "proc:115")]),
        rec(603, "proc:90", &[(613, "proc:91")]),
        rec(604, "proc:129", &[(614, "proc:130")]),
        rec(605, "proc:139", &[(615, "proc:140")]),
        RecordedMcpGroupInput::BarePgid(606),
        rec(607, "proc:95", &[(617, "proc:100")]),
        rec(608, "proc:96", &[(618, "proc:100")]),
        rec(609, "proc:97", &[(619, "proc:100")]),
        rec(610, "proc:98", &[]),
        RecordedMcpGroupInput::BarePgid(400),
        RecordedMcpGroupInput::BarePgid(daemon_pid),
        RecordedMcpGroupInput::BarePgid(699),
    ];
    assert_eq!(select_daemon_mcp_groups(daemon_pid, &recorded, &processes, None, None), vec![601, 602, 620]);
}

/// ts: serve stop force-stops an orphaned MCP grandchild survivor after its wrapper exited
#[tokio::test(flavor = "multi_thread")]
async fn serve_stop_force_stops_orphaned_mcp_grandchild_survivor() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let wrapper = box_env.agent_dir.join("mcp-wrapper.sh");
    let pids_file = box_env.agent_dir.join("pids.json");
    let grandchild_file = box_env.agent_dir.join("grandchild.json");
    fs::create_dir_all(&box_env.lock).unwrap();
    fs::set_permissions(&box_env.lock, fs::Permissions::from_mode(0o700)).unwrap();

    // Wrapper spawns a stubborn grandchild in the same process group inheriting stdout/stderr,
    // records PIDs, and exits immediately.
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\n/bin/sh -c \"trap '' TERM; sleep 60\" </dev/null &\nGC=$!\nprintf '{{\"wrapper\":%d,\"grandchild\":%d}}\\n' $$ $GC > \"{}.tmp\"\nmv \"{}.tmp\" \"{}\"\nexit 0\n",
            grandchild_file.display(),
            grandchild_file.display(),
            grandchild_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();

    let exe = std::env::current_exe().unwrap();
    let argv =
        vec![exe.to_string_lossy().into_owned(), "serve".to_owned(), "--exact".to_owned(), "--nocapture".to_owned()];
    let mut cmd = Command::new(&exe);
    cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).env_clear();
    for (k, v) in box_env.env.iter() {
        cmd.env(k, v);
    }
    cmd.env("AIDEN_SERVE_DAEMON_MODE", "stuck-orphan-mcp")
        .env("AIDEN_TEST_MCP_WRAPPER", &wrapper)
        .env("AIDEN_TEST_GRANDCHILD_FILE", &grandchild_file)
        .env("AIDEN_TEST_PIDS_FILE", &pids_file);
    let mut daemon = cmd.spawn_locked().unwrap();
    let daemon_pid = i32::try_from(daemon.id()).unwrap();
    let daemon_reaper = tokio::task::spawn_blocking(move || daemon.wait());

    let ready_deadline = Instant::now() + Duration::from_secs(10);
    while !pids_file.exists() && Instant::now() < ready_deadline {
        sleep(Duration::from_millis(25)).await;
    }
    assert!(pids_file.exists(), "stuck daemon failed to start wrapper fixture");
    let started: Value = serde_json::from_str(&fs::read_to_string(&pids_file).unwrap()).unwrap();
    let wrapper_pid = i32::try_from(started["wrapper"].as_i64().unwrap()).unwrap();
    let grandchild_pid = i32::try_from(started["grandchild"].as_i64().unwrap()).unwrap();
    let group_pgid = i32::try_from(started["group"].as_i64().unwrap()).unwrap();

    let cleanup = |dp: i32, gp: i32, gc: i32| {
        for p in [dp, gp, gc] {
            if let Some(raw) = rustix::process::Pid::from_raw(p) {
                rustix::process::kill_process_group(raw, rustix::process::Signal::KILL).ok();
                rustix::process::kill_process(raw, rustix::process::Signal::KILL).ok();
            }
        }
    };

    let wait_exit = Instant::now() + Duration::from_secs(5);
    while pid_alive(wrapper_pid) && Instant::now() < wait_exit {
        sleep(Duration::from_millis(25)).await;
    }
    assert!(!pid_alive(wrapper_pid), "wrapper leader should have exited and been reaped");
    assert!(is_process_running(grandchild_pid), "grandchild survivor should still be running");

    let mcp_groups_file = box_env.lock.join("mcp-groups.json");
    let has_recorded_survivor = || -> bool {
        let Ok(text) = fs::read_to_string(&mcp_groups_file) else { return false };
        let Ok(val) = serde_json::from_str::<Value>(&text) else { return false };
        val["groupRecords"].as_array().is_some_and(|records| {
            records.iter().any(|rec| {
                rec["pgid"].as_i64() == Some(i64::from(group_pgid))
                    && rec["survivors"].as_array().is_some_and(|survivors| {
                        survivors.iter().any(|s| s["pid"].as_i64() == Some(i64::from(grandchild_pid)))
                    })
            })
        })
    };
    let wait_recorded = Instant::now() + Duration::from_secs(5);
    while !has_recorded_survivor() && Instant::now() < wait_recorded {
        sleep(Duration::from_millis(25)).await;
    }
    if !has_recorded_survivor() {
        cleanup(daemon_pid, group_pgid, grandchild_pid);
        drop(daemon_reaper.await);
        panic!("daemon did not record orphaned MCP grandchild survivor in mcp-groups.json");
    }

    atomic_json(
        &box_env.lock.join("owner.json"),
        &json!({
            "detached": true,
            "pid": daemon_pid,
            "argv": argv,
            "startedAt": SystemClock::new().now_ms(),
            "token": "orphan-test"
        }),
    )
    .unwrap();
    fs::write(&box_env.socket, "").unwrap();

    let stop_result = stop_daemon(&box_env.agent_dir, Duration::from_secs(1), &box_env.env).await;
    drop(daemon_reaper.await);
    let stop_deadline = Instant::now() + Duration::from_secs(5);
    while (is_process_running(daemon_pid) || is_process_running(grandchild_pid)) && Instant::now() < stop_deadline {
        sleep(Duration::from_millis(25)).await;
    }
    let daemon_still = is_process_running(daemon_pid);
    let grandchild_still = is_process_running(grandchild_pid);
    cleanup(daemon_pid, group_pgid, grandchild_pid);

    let stopped = stop_result.unwrap();
    assert!(stopped.stopped);
    assert_eq!(stopped.pid, daemon_pid);
    assert_eq!(stopped.forced, Some(true));
    assert!(!daemon_still, "daemon must be stopped");
    assert!(!grandchild_still, "orphaned MCP grandchild survivor must be stopped");
    assert!(!box_env.lock.exists());
}

/// ts: serve stop fails closed and spares unrelated same-UID leaderless groups matching a stale mcp-groups record
#[tokio::test(flavor = "multi_thread")]
async fn serve_stop_fails_closed_and_spares_unrelated_leaderless_groups() {
    let box_env = Sandbox::new("aiden-serve-life-");
    let unrelated_wrapper = box_env.agent_dir.join("unrelated-wrapper.sh");
    let daemon_ready_file = box_env.agent_dir.join("stuck-daemon.ready");
    fs::create_dir_all(&box_env.lock).unwrap();
    fs::set_permissions(&box_env.lock, fs::Permissions::from_mode(0o700)).unwrap();

    fs::write(
        &unrelated_wrapper,
        "#!/bin/sh\nOUT=\"$1\"\n/bin/sh -c \"trap '' TERM; sleep 60\" </dev/null >/dev/null 2>&1 &\nCH=$!\nprintf '{\"wrapper\":%d,\"child\":%d}\\n' $$ $CH > \"$OUT.tmp\"\nmv \"$OUT.tmp\" \"$OUT\"\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&unrelated_wrapper, fs::Permissions::from_mode(0o755)).unwrap();

    let spawn_leaderless = |label: &str| {
        let out_file = box_env.agent_dir.join(format!("{label}.json"));
        let mut child = Command::new("/bin/sh")
            .args([unrelated_wrapper.to_string_lossy().as_ref(), out_file.to_string_lossy().as_ref()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn_locked()
            .unwrap();
        drop(child.wait());
        let parsed: Value = serde_json::from_str(&fs::read_to_string(&out_file).unwrap()).unwrap();
        (
            i32::try_from(parsed["wrapper"].as_i64().unwrap()).unwrap(),
            i32::try_from(parsed["child"].as_i64().unwrap()).unwrap(),
        )
    };

    let (wrap_a, child_a) = spawn_leaderless("stale-incarnation");
    let (wrap_b, child_b) = spawn_leaderless("stale-unproven");

    let exe = std::env::current_exe().unwrap();
    let argv =
        vec![exe.to_string_lossy().into_owned(), "serve".to_owned(), "--exact".to_owned(), "--nocapture".to_owned()];
    let mut cmd = Command::new(&exe);
    cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).env_clear();
    for (k, v) in box_env.env.iter() {
        cmd.env(k, v);
    }
    cmd.env("AIDEN_SERVE_DAEMON_MODE", "stuck-daemon").env("AIDEN_TEST_READY_FILE", &daemon_ready_file);
    let mut daemon = cmd.spawn_locked().unwrap();
    let daemon_pid = i32::try_from(daemon.id()).unwrap();
    let daemon_reaper = tokio::task::spawn_blocking(move || daemon.wait());

    let cleanup = |pids: &[i32]| {
        for &p in pids {
            if let Some(raw) = rustix::process::Pid::from_raw(p) {
                rustix::process::kill_process_group(raw, rustix::process::Signal::KILL).ok();
                rustix::process::kill_process(raw, rustix::process::Signal::KILL).ok();
            }
        }
    };

    let ready_deadline = Instant::now() + Duration::from_secs(10);
    while !daemon_ready_file.exists() && Instant::now() < ready_deadline {
        sleep(Duration::from_millis(25)).await;
    }
    assert!(daemon_ready_file.exists());
    assert!(is_process_running(daemon_pid));
    assert!(!pid_alive(wrap_a));
    assert!(!pid_alive(wrap_b));
    assert!(is_process_running(child_a));
    assert!(is_process_running(child_b));

    let token = "stale-pgid-reuse-test";
    atomic_json(
        &box_env.lock.join("owner.json"),
        &json!({
            "detached": true,
            "pid": daemon_pid,
            "argv": argv,
            "startedAt": SystemClock::new().now_ms(),
            "token": token
        }),
    )
    .unwrap();
    atomic_json(
        &box_env.lock.join("mcp-groups.json"),
        &json!({
            "pid": daemon_pid,
            "token": token,
            "groups": [wrap_a, wrap_b],
            "groupRecords": [
                {
                    "pgid": wrap_a,
                    "leaderStartId": "proc:1",
                    "survivors": [{ "pid": child_a, "startId": "proc:1" }]
                },
                {
                    "pgid": wrap_b,
                    "leaderStartId": "proc:2",
                    "survivors": []
                }
            ]
        }),
    )
    .unwrap();
    fs::write(&box_env.socket, "").unwrap();

    let stop_result = stop_daemon(&box_env.agent_dir, Duration::from_secs(1), &box_env.env).await;
    drop(daemon_reaper.await);
    let stop_deadline = Instant::now() + Duration::from_secs(5);
    while is_process_running(daemon_pid) && Instant::now() < stop_deadline {
        sleep(Duration::from_millis(25)).await;
    }
    let daemon_still = is_process_running(daemon_pid);
    let child_a_still = is_process_running(child_a);
    let child_b_still = is_process_running(child_b);
    cleanup(&[daemon_pid, wrap_a, child_a, wrap_b, child_b]);

    let stopped = stop_result.unwrap();
    assert!(stopped.stopped);
    assert_eq!(stopped.pid, daemon_pid);
    assert_eq!(stopped.forced, Some(true));
    assert!(!daemon_still, "daemon must be stopped");
    assert!(child_a_still, "unrelated same-UID leaderless group with stale startId must be spared");
    assert!(child_b_still, "unrelated same-UID leaderless group without survivor proof must be spared");
    assert!(!box_env.lock.exists());
}

/// `recorded_is_serve` and `stop_daemon` never treat an unrelated Aiden command with `serve` as a
/// trailing argument (e.g., `workspace add serve`) as the daemon (Finding 6).
#[tokio::test(flavor = "multi_thread")]
async fn stop_daemon_refuses_and_never_kills_aiden_command_with_serve_as_argument() {
    assert!(recorded_is_serve(&["aiden-server".into(), "serve".into()]));
    assert!(recorded_is_serve(&["/usr/local/bin/aiden".into(), "serve".into(), "--daemon".into()]));
    assert!(recorded_is_serve(&["node".into(), "/app/cli.js".into(), "serve".into()]));
    assert!(recorded_is_serve(&["/bin/sh".into(), "/tmp/wrapper.sh".into(), "serve".into()]));
    assert!(!recorded_is_serve(&["aiden-server".into(), "workspace".into(), "add".into(), "serve".into()]));
    assert!(!recorded_is_serve(&["aiden-server".into(), "workspace".into(), "serve".into()]));
    assert!(!recorded_is_serve(&[
        "/bin/sh".into(),
        "/tmp/wrapper.sh".into(),
        "workspace".into(),
        "add".into(),
        "serve".into()
    ]));
    assert!(!recorded_is_serve(&["node".into(), "/app/cli.js".into(), "workspace".into(), "serve".into()]));

    // Spawn a real live process whose command line has `serve` as a trailing argument.
    let box_env = Sandbox::new("aiden-serve-arg-");
    let script = box_env.agent_dir.join("not-daemon.sh");
    fs::write(&script, "sleep 30\n").unwrap();
    let argv = vec![
        "/bin/sh".to_owned(),
        script.to_string_lossy().into_owned(),
        "workspace".to_owned(),
        "add".to_owned(),
        "serve".to_owned(),
    ];
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_locked()
        .unwrap();
    let pid = i32::try_from(child.id()).unwrap();
    fs::create_dir_all(&box_env.lock).unwrap();
    fs::set_permissions(&box_env.lock, fs::Permissions::from_mode(0o700)).unwrap();
    atomic_json(
        &box_env.lock.join("owner.json"),
        &json!({
            "pid": pid,
            "argv": argv,
            "startedAt": SystemClock::new().now_ms(),
            "token": "arg-test"
        }),
    )
    .unwrap();
    sleep(Duration::from_millis(100)).await;

    let res = stop_daemon(&box_env.agent_dir, Duration::from_secs(1), &box_env.env).await;
    let alive_after = child.try_wait().unwrap().is_none();
    drop(child.kill());
    drop(child.wait());

    let err = res.unwrap_err();
    assert!(err.contains("running Aiden command"), "expected Aiden refusal, got: {err}");
    assert!(alive_after, "non-daemon Aiden command must NEVER be killed");
    assert!(box_env.lock.exists(), "lease must remain untouched");
}

/// `serve` refuses startup if `daemon-chat-deletions.json` is corrupt and recovers interrupted
/// deletions on startup (Finding 2).
#[tokio::test(flavor = "multi_thread")]
async fn serve_refuses_corrupt_chat_deletions_and_recovers_interrupted_deletion() {
    let box_env = Sandbox::new("aiden-serve-del-");
    fs::write(box_env.agent_dir.join("daemon-chat-deletions.json"), "{corrupt json").unwrap();
    let failed = serve(
        &box_env.agent_dir,
        CancellationToken::new(),
        ServeOptions { remote: false, ..ServeOptions::default() },
        &box_env.env,
    )
    .await;
    assert!(failed.is_err(), "corrupt daemon-chat-deletions.json must abort startup");
    assert!(!box_env.lock.exists(), "lease must be released on failed startup");

    // A valid interrupted deletion record is recovered and cleared at startup.
    let chats_dir = box_env.agent_dir.join("daemon-chats");
    fs::create_dir_all(&chats_dir).unwrap();
    let store = aiden_chats::store::ChatStore::new(chats_dir, aiden_chats::store::ChatStoreOptions::default());
    store
        .create(aiden_chats::store::NewChat {
            id: Some("chat-recover-1".to_owned()),
            title: Some("Recover Me".to_owned()),
            workspace_id: None,
            bot_id: None,
            owner: None,
            started_by: None,
            ephemeral: false,
            provider_id: None,
            model: None,
            assert_current: None,
        })
        .unwrap();
    assert!(store.get("chat-recover-1").unwrap().is_some());
    atomic_json(&box_env.agent_dir.join("daemon-chat-deletions.json"), &json!(["chat-recover-1"])).unwrap();

    let shutdown = CancellationToken::new();
    let cancel_on_ready = shutdown.clone();
    serve(
        &box_env.agent_dir,
        shutdown,
        ServeOptions {
            remote: false,
            on_ready: Some(Arc::new(move || cancel_on_ready.cancel())),
            ..ServeOptions::default()
        },
        &box_env.env,
    )
    .await
    .unwrap();
    assert!(store.get("chat-recover-1").unwrap().is_none(), "interrupted chat deletion must be completed on startup");
    let deletions_path = box_env.agent_dir.join("daemon-chat-deletions.json");
    if deletions_path.exists() {
        let remaining: Vec<Value> = serde_json::from_str(&fs::read_to_string(&deletions_path).unwrap()).unwrap();
        assert!(remaining.is_empty(), "interrupted deletion journal must be drained: {remaining:?}");
    }
}

/// Workspace contract uses `cli-<sha256[..24]>` IDs, `ask`/`full`/`none` tiers, validates folder
/// existence, supports `scratch`, and works offline via `workspace_admin_command` (Finding 5).
#[tokio::test(flavor = "multi_thread")]
async fn workspace_uses_cli_ids_ask_full_none_tiers_and_validates_folders() {
    let box_env = Sandbox::new("aiden-serve-ws-");
    let folder = box_env.root_path.join("my-repo");
    fs::create_dir_all(&folder).unwrap();
    let canon = fs::canonicalize(&folder).unwrap();
    let expected_id = cli_workspace_id(&canon.to_string_lossy());
    assert!(expected_id.starts_with("cli-") && expected_id.len() == 28);

    // Offline add takes the serve lease and succeeds.
    let added = workspace_admin_command(
        &box_env.agent_dir,
        &["add".to_owned(), folder.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    assert_eq!(added["id"], json!(expected_id));
    assert_eq!(added["access"], json!("ask"));
    assert!(!box_env.lock.exists(), "offline admin command must release lease");

    // Non-existent folder is refused.
    let missing = box_env.root_path.join("does-not-exist");
    let missing_err = workspace_admin_command(
        &box_env.agent_dir,
        &["add".to_owned(), missing.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap_err();
    assert!(missing_err.contains("No folder") || missing_err.contains("exist"), "err={missing_err}");

    // Legacy `read` / `write` tiers are rejected; `full`, `ask`, `none` succeed.
    for bad_tier in ["read", "write"] {
        let err = workspace_admin_command(
            &box_env.agent_dir,
            &["access".to_owned(), expected_id.clone(), bad_tier.to_owned()],
            &box_env.env,
        )
        .await
        .unwrap_err();
        assert!(err.contains("full") && err.contains("ask") && err.contains("none"), "err={err}");
    }
    let full = workspace_admin_command(
        &box_env.agent_dir,
        &["access".to_owned(), expected_id.clone(), "full".to_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    assert_eq!(full["access"], json!("full"));

    // Scratch workspace gets a `w-` id and `scratch: true`.
    let scratch = workspace_admin_command(&box_env.agent_dir, &["scratch".to_owned()], &box_env.env).await.unwrap();
    assert!(scratch["id"].as_str().is_some_and(|s| s.starts_with("w-")), "scratch={scratch}");
    assert_eq!(scratch["scratch"], json!(true));
    assert_eq!(scratch["access"], json!("ask"));

    // Remove deletes the workspace cleanly and returns the removed record.
    let removed =
        workspace_admin_command(&box_env.agent_dir, &["remove".to_owned(), expected_id.clone()], &box_env.env)
            .await
            .unwrap();
    assert_eq!(removed["id"], json!(expected_id));
    let remaining = workspace_admin_command(&box_env.agent_dir, &["list".to_owned()], &box_env.env).await.unwrap();
    assert!(!remaining.as_array().unwrap().iter().any(|w| w["id"] == json!(expected_id)));
}

/// Real scheduler starts with `serve`, executes bound scripts via `schedule run`, and supports all
/// 10 schedule actions including `status`, `preview`, `runs`, `notifications`, `pause`, `resume`, `remove` (Findings 2 & 8).
#[tokio::test(flavor = "multi_thread")]
async fn serve_starts_real_scheduler_and_supports_all_schedule_actions() {
    let box_env = Sandbox::new("aiden-serve-sched-").with_env(&[("PAGER", "less"), ("AIDEN_SAMPLE_TOKEN", "secret")]);
    let mut server = box_env.start_foreground(&["serve", "--no-remote"], None, "listening at").await;

    let project = box_env.root_path.join("sched-proj");
    let scripts_dir = project.join(".aiden").join("scripts");
    fs::create_dir_all(&scripts_dir).unwrap();
    let marker = project.join("ran.txt");
    let script_path = scripts_dir.join("ping.sh");
    fs::write(&script_path, "#!/bin/sh\necho $PAGER ${AIDEN_SAMPLE_TOKEN-none} > ran.txt\necho ok-output\n").unwrap();
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();

    let ws = remote_daemon_command(
        &box_env.agent_dir,
        "workspace",
        &["add".to_owned(), project.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    remote_daemon_command(
        &box_env.agent_dir,
        "workspace",
        &["access".to_owned(), ws_id.clone(), "full".to_owned()],
        &box_env.env,
    )
    .await
    .unwrap();

    let input_path = box_env.root_path.join("sched.json");
    fs::write(
        &input_path,
        serde_json::to_string(&json!({
            "name": "Ping Script",
            "mode": "script",
            "cron": "0 9 * * *",
            "timezone": "UTC",
            "script": "ping.sh",
            "permission": "full",
            "enabled": true,
            "workspaceId": ws_id
        }))
        .unwrap(),
    )
    .unwrap();
    let saved = remote_daemon_command(
        &box_env.agent_dir,
        "schedule",
        &["save".to_owned(), input_path.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    let task_id = saved["id"].as_str().unwrap().to_owned();

    // `schedule status` & `schedule preview`.
    let status =
        remote_daemon_command(&box_env.agent_dir, "schedule", &["status".to_owned()], &box_env.env).await.unwrap();
    assert!(status["nextRunAt"].as_i64().is_some(), "status={status}");
    let preview = remote_daemon_command(
        &box_env.agent_dir,
        "schedule",
        &["preview".to_owned(), "0 9 * * *".to_owned(), "UTC".to_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    assert_eq!(preview.as_array().unwrap().len(), 5);

    // `schedule run <id>` executes the real bound script and records its run.
    let run = remote_daemon_command(&box_env.agent_dir, "schedule", &["run".to_owned(), task_id.clone()], &box_env.env)
        .await
        .unwrap();
    assert_eq!(run["result"], json!("success"), "run={run}");
    assert_eq!(fs::read_to_string(&marker).unwrap().trim(), "cat none", "`agentShellCommandEnvironment`");

    let runs =
        remote_daemon_command(&box_env.agent_dir, "schedule", &["runs".to_owned(), task_id.clone()], &box_env.env)
            .await
            .unwrap();
    assert!(!runs.as_array().unwrap().is_empty(), "runs={runs}");

    // `schedule notifications` validates cursor and returns notifications.
    let bad_cursor = remote_daemon_command(
        &box_env.agent_dir,
        "schedule",
        &["notifications".to_owned(), "not-a-number".to_owned()],
        &box_env.env,
    )
    .await
    .unwrap_err();
    assert!(bad_cursor.message.contains("epoch-milliseconds"), "{}", bad_cursor.message);
    let notes = remote_daemon_command(
        &box_env.agent_dir,
        "schedule",
        &["notifications".to_owned(), "0".to_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    assert!(!notes["notifications"].as_array().unwrap().is_empty(), "notes={notes}");

    // `pause`, `resume`, and `remove`.
    let paused =
        remote_daemon_command(&box_env.agent_dir, "schedule", &["pause".to_owned(), task_id.clone()], &box_env.env)
            .await
            .unwrap();
    assert_eq!(paused["enabled"], json!(false));
    let resumed =
        remote_daemon_command(&box_env.agent_dir, "schedule", &["resume".to_owned(), task_id.clone()], &box_env.env)
            .await
            .unwrap();
    assert_eq!(resumed["enabled"], json!(true));
    let removed =
        remote_daemon_command(&box_env.agent_dir, "schedule", &["remove".to_owned(), task_id.clone()], &box_env.env)
            .await
            .unwrap();
    assert_eq!(removed["removed"], json!(task_id));

    server.send_sigterm();
    assert_eq!(server.wait_exit().await.code(), Some(0));
}

/// Real `bots create`/`list`/`get` persists Bots via `aiden-bots` and `apps` manages real
/// `AidenMcpHost` (Finding 4).
#[tokio::test(flavor = "multi_thread")]
async fn bots_create_persists_real_bot_and_apps_manage_real_mcp_host() {
    let box_env = Sandbox::new("aiden-serve-bots-");
    // Configure a real provider + API key so Bot creation succeeds through aiden-bots, in the form Pi's
    // model runtime reads (packages/cli/src/providers.ts:90-104).
    atomic_json(
        &box_env.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "openai": {
                    "api": "openai-completions",
                    "baseUrl": "https://api.openai.com/v1",
                    "apiKey": "sk-test-key-1234",
                    "models": [{ "id": "gpt-4o-mini" }]
                }
            }
        }),
    )
    .unwrap();
    let mut server = box_env.start_foreground(&["serve"], None, "Aiden Remote listening").await;

    // Create a real Bot and verify it is persisted and queryable via `bots list` and `bots get`.
    let bot_file = box_env.root_path.join("bot.json");
    fs::write(
        &bot_file,
        serde_json::to_string(&json!({
            "bot": {
                "name": "Triage",
                "instructions": "Help triage issues.",
                "avatar": { "version": 1, "shape": "wisp", "color": "lilac" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let created = remote_daemon_command(
        &box_env.agent_dir,
        "bots",
        &["create".to_owned(), bot_file.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    let bot_id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["name"], json!("Triage"));

    let listed = remote_daemon_command(&box_env.agent_dir, "bots", &["list".to_owned()], &box_env.env).await.unwrap();
    assert!(
        listed.as_array().unwrap().iter().any(|b| b["id"].as_str() == Some(bot_id.as_str())),
        "created bot must appear in bots list: {listed}"
    );
    let fetched =
        remote_daemon_command(&box_env.agent_dir, "bots", &["get".to_owned(), bot_id], &box_env.env).await.unwrap();
    assert_eq!(fetched["name"], json!("Triage"));

    // Manage real outside apps via AidenMcpHost (`apps on`, `connect`, `list`, `revoke`, `off`).
    let on = remote_daemon_command(&box_env.agent_dir, "apps", &["on".to_owned()], &box_env.env).await.unwrap();
    assert_eq!(on["enabled"], json!(true));
    assert_eq!(on["running"], json!(true));
    let connected = remote_daemon_command(
        &box_env.agent_dir,
        "apps",
        &["connect".to_owned(), "ClaudeCode".to_owned(), "read".to_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    let app_id = connected["app"]["id"].as_str().unwrap().to_owned();
    assert!(connected["token"].as_str().is_some_and(|c| !c.is_empty()), "connected={connected}");
    let apps = remote_daemon_command(&box_env.agent_dir, "apps", &["list".to_owned()], &box_env.env).await.unwrap();
    assert!(apps["apps"].as_array().unwrap().iter().any(|a| a["id"].as_str() == Some(app_id.as_str())));
    let revoked =
        remote_daemon_command(&box_env.agent_dir, "apps", &["revoke".to_owned(), app_id], &box_env.env).await.unwrap();
    assert_eq!(revoked["revoked"], json!(true));
    let off = remote_daemon_command(&box_env.agent_dir, "apps", &["off".to_owned()], &box_env.env).await.unwrap();
    assert_eq!(off["enabled"], json!(false));

    server.send_sigterm();
    assert_eq!(server.wait_exit().await.code(), Some(0));
}

/// Hooks command exposes `scriptFiles`/`scriptCoverage`/`lastRun`, supports `enable`/`disable`/`test`,
/// enforces exact refusal text & offline fallback, and protects `<agentDir>/hooks` (Findings 9, 10, 11).
#[tokio::test(flavor = "multi_thread")]
async fn hooks_metadata_enable_disable_test_offline_and_protected_root() {
    let box_env = Sandbox::new("aiden-serve-hooks-");
    let project = box_env.root_path.join("hook-proj");
    fs::create_dir_all(project.join(".aiden")).unwrap();
    let script_file = project.join(".aiden").join("check.sh");
    fs::write(&script_file, "#!/bin/sh\necho hook-ran\n").unwrap();
    fs::set_permissions(&script_file, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        project.join(".aiden").join("hooks.json"),
        serde_json::to_string(&json!({
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "sh .aiden/check.sh" }] }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Register workspace offline and test offline hooks_admin_command refusal + approval.
    workspace_admin_command(
        &box_env.agent_dir,
        &["add".to_owned(), project.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();

    let listed = hooks_admin_command(&box_env.agent_dir, &["list".to_owned()], false, &box_env.env).await.unwrap();
    let hooks = listed["hooks"].as_array().unwrap();
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0]["scriptFiles"], json!([".aiden/check.sh"]), "hook={}", hooks[0]);

    let id = hooks[0]["id"].as_str().unwrap().to_owned();
    let digest = hooks[0]["digest"].as_str().unwrap().to_owned();

    // Refusal text matches TS exactly when `--yes` is not supplied.
    let refused = hooks_admin_command(
        &box_env.agent_dir,
        &["approve".to_owned(), id.clone(), digest.clone()],
        false,
        &box_env.env,
    )
    .await
    .unwrap_err();
    assert_eq!(
        refused,
        "aiden hooks approve must be run by a person at a terminal: stdin and stdout must both be a TTY."
    );

    // Offline approve succeeds and releases serve.lock.
    let approved = hooks_admin_command(
        &box_env.agent_dir,
        &["approve".to_owned(), id.clone(), digest.clone()],
        true,
        &box_env.env,
    )
    .await
    .unwrap();
    assert_eq!(approved["status"], json!("active"));
    assert!(!box_env.lock.exists());

    // Offline disable/enable return the hook row; enable enforces TTY and unknown id fails.
    let disabled = hooks_admin_command(&box_env.agent_dir, &["disable".to_owned(), id.clone()], false, &box_env.env)
        .await
        .unwrap();
    assert_eq!(disabled["id"], json!(id));
    assert_eq!(disabled["status"], json!("disabled"));
    assert!(
        hooks_admin_command(&box_env.agent_dir, &["enable".to_owned(), id.clone()], false, &box_env.env)
            .await
            .unwrap_err()
            .contains("must be run by a person at a terminal")
    );
    let enabled =
        hooks_admin_command(&box_env.agent_dir, &["enable".to_owned(), id.clone()], true, &box_env.env).await.unwrap();
    assert_eq!(enabled["id"], json!(id));
    assert_eq!(enabled["status"], json!("active"));
    assert!(
        hooks_admin_command(
            &box_env.agent_dir,
            &["enable".to_owned(), "unknown-hook-id".to_owned()],
            true,
            &box_env.env
        )
        .await
        .is_err()
    );

    // `hooks test <id> <digest>` runs the hook command.
    let tested =
        hooks_admin_command(&box_env.agent_dir, &["test".to_owned(), id, digest], true, &box_env.env).await.unwrap();
    assert_eq!(tested["exitCode"], json!(0), "tested={tested}");
    assert_eq!(tested["stdout"], json!("hook-ran\n"), "tested={tested}");

    // Starting `serve` registers `<agentDir>/hooks` as a protected coding root (Finding 11).
    let shutdown = CancellationToken::new();
    let cancel_on_ready = shutdown.clone();
    serve(
        &box_env.agent_dir,
        shutdown,
        ServeOptions {
            remote: false,
            on_ready: Some(Arc::new(move || cancel_on_ready.cancel())),
            ..ServeOptions::default()
        },
        &box_env.env,
    )
    .await
    .unwrap();
    let protected_hook_file = box_env.agent_dir.join("hooks").join("hooks.json");
    assert!(
        aiden_tools::coding::is_protected_agent_config_path(&protected_hook_file.to_string_lossy()),
        "<agentDir>/hooks must be registered as protected"
    );
}

/// `parse_recorded_mcp_groups` tolerates individual malformed records and honors explicit empty
/// `groupRecords: []` without falling back to legacy `groups`, and `ensure_private_directory` creates
/// private `0700` directories atomically (Findings 16 & 17).
#[test]
fn parse_recorded_mcp_groups_and_private_directory_mode() {
    let mixed = json!({
        "pid": 500,
        "groups": [901],
        "groupRecords": [
            { "pgid": "bad-type" },
            { "pgid": 601, "leaderStartId": "proc:100", "survivors": [{ "pid": 611, "startId": "proc:101" }] }
        ]
    });
    let parsed_mixed = parse_recorded_mcp_groups(&mixed, 500);
    assert_eq!(parsed_mixed.len(), 1);
    assert!(matches!(
        &parsed_mixed[0],
        RecordedMcpGroupInput::Record(r) if r.pgid == 601 && r.survivors.len() == 1
    ));

    let explicit_empty = json!({
        "pid": 500,
        "groups": [901, 902],
        "groupRecords": []
    });
    assert!(
        parse_recorded_mcp_groups(&explicit_empty, 500).is_empty(),
        "explicit empty groupRecords must not fall back to legacy groups"
    );

    let tmp = tempfile::Builder::new().prefix("aiden-priv-dir-").tempdir().unwrap();
    let nested = tmp.path().join("a").join("b");
    let env = EnvSnapshot::capture_all();
    ensure_private_directory(&nested, ExistingDirPolicy::Reject, &env).unwrap();
    let mode = fs::metadata(&nested).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

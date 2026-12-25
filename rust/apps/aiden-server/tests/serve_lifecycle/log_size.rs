//! The shipped `aiden serve` keeps `serve.log` to 10 MiB and one backup.

use std::fs::{self, OpenOptions};
use std::process::{Command, Stdio};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_server::serve_lifetime::SERVE_LOG_MAX_BYTES;
use tokio::time::{Instant, sleep};

use crate::support::{Sandbox, parse_cli_json};

fn grow(sandbox: &Sandbox, bytes: u64) {
    let log = OpenOptions::new().create(true).append(true).open(sandbox.agent_dir.join("serve.log")).unwrap();
    log.set_len(bytes).unwrap();
}

fn size(sandbox: &Sandbox, name: &str) -> Option<u64> {
    fs::metadata(sandbox.agent_dir.join(name)).ok().map(|metadata| metadata.len())
}

async fn until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !condition() {
        assert!(Instant::now() < deadline, "{what}");
        sleep(Duration::from_millis(25)).await;
    }
}

/// main: packages/cli/src/serve-lifecycle.ts:880 (before a start) and serve.ts:70 (while it runs).
#[tokio::test(flavor = "multi_thread")]
async fn a_server_starts_a_new_log_and_cuts_the_one_it_writes_to() {
    let mut sandbox = Sandbox::new("aiden-e2e-log-");
    sandbox.stop_server_on_drop();
    grow(&sandbox, SERVE_LOG_MAX_BYTES + 1);
    let started = sandbox.run_cli(&["serve", "--daemon", "--no-remote"], None);
    assert!(started.status.success(), "{}", String::from_utf8_lossy(&started.stderr));
    assert_eq!(size(&sandbox, "serve.log.1"), Some(SERVE_LOG_MAX_BYTES + 1));
    assert!(size(&sandbox, "serve.log").unwrap() < 100_000);
    parse_cli_json(&sandbox.run_cli(&["serve", "stop"], None));

    // As launchd starts it: the log is already open, for appending.
    grow(&sandbox, SERVE_LOG_MAX_BYTES + 4_096);
    let log = || OpenOptions::new().append(true).open(sandbox.agent_dir.join("serve.log")).unwrap();
    let mut command = Command::new(&sandbox.wrapper);
    command.args(["serve", "--no-remote"]).stdin(Stdio::null()).stdout(log()).stderr(log()).env_clear();
    let mut server = command.envs(sandbox.env.iter()).spawn_locked().unwrap();
    until("the running server cuts its log", || size(&sandbox, "serve.log").unwrap() < 100_000).await;
    assert_eq!(size(&sandbox, "serve.log.1"), Some(SERVE_LOG_MAX_BYTES));
    until("the server is up", || sandbox.socket.exists()).await;
    parse_cli_json(&sandbox.run_cli(&["serve", "stop"], None));
    server.wait().unwrap();
}

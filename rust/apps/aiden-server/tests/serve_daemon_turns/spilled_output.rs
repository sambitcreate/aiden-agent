//! port-of: packages/cli/tests/daemon-turns.test.mjs
//!
//! Where the whole output of a long command goes while the turn runs, and that nothing of it is left
//! (main's #1246). The title after "v0.75:" is that of `packages/cli/tests/daemon-turns.test.mjs`
//! there; the file on this branch is older.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_json::{Value, json};
use aiden_server::daemon_turns::{DaemonApprovalDecision, WorkspaceAccess, atomic_json};

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, StepFn, begin_turn, call_tool, hang_after, read_json_file, reply,
    tool_result_seen, wait_until,
};

/// A server whose commands and files have a temporary folder of their own.
struct Fixture {
    daemon: DaemonFixture,
    temp: tempfile::TempDir,
}

impl Fixture {
    async fn new(access: WorkspaceAccess) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let env = EnvSnapshot::from_pairs([("PATH", "/usr/bin:/bin"), ("TMPDIR", temp.path().to_str().unwrap())]);
        let options = FixtureOptions { access: Some(access), env: Some(env), ..FixtureOptions::default() };
        Self { daemon: DaemonFixture::new(options).await, temp }
    }

    fn files(&self) -> Vec<PathBuf> {
        fs::read_dir(self.temp.path()).unwrap().map(|entry| entry.unwrap().path()).collect()
    }
}

fn long_command(tag: &str) -> StepFn {
    call_tool("run_command", json!({ "command": format!("echo {tag}; seq 1 9000"), "description": "Counts" }))
}

/// The file that the newest tool result in `request` names.
fn named_file(request: &Value) -> PathBuf {
    let messages = request.get("messages").and_then(Value::as_array).unwrap();
    let text = messages.last().unwrap().get("content").and_then(Value::as_str).unwrap();
    let (_, rest) = text.split_once("full output saved to ").unwrap_or_else(|| panic!("no file: {text}"));
    let (path, rest) = rest.split_once(' ').unwrap();
    assert!(rest.starts_with("(outside workspace; inspect with run_command such as sed/rg, not read_file)"), "{rest}");
    PathBuf::from(path)
}

/// v0.75: daemon run_command spills oversized output only in full access, caps per-turn spill files at 8, and cleans them up on turn exit
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn long_output_is_saved_only_with_full_access_eight_files_at_most_and_none_after_the_turn() {
    let full = Fixture::new(WorkspaceAccess::Full).await;
    let f = &full.daemon;
    // Each step sees the result of the command before it: the file, and whether the first is still there.
    let seen: Arc<Mutex<Vec<(PathBuf, String, bool)>>> = Arc::default();
    f.server.push_step(long_command("s0"));
    for index in 1..=9 {
        let seen = Arc::clone(&seen);
        f.server.push_step(Box::new(move |stream, body, headers| {
            let file = named_file(body);
            let text = fs::read_to_string(&file).unwrap_or_default();
            let mut seen = seen.lock().unwrap();
            let first = seen.first().map_or(&file, |(first, _, _)| first).exists();
            seen.push((file, text, first));
            let next = if index < 9 { long_command(&format!("s{index}")) } else { reply("Finished.") };
            next(stream, body, headers);
        }));
    }
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "spill-full", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("spill-full").await;
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 9);
    for (index, (file, text, first_is_there)) in seen.iter().enumerate() {
        assert!(text.starts_with(&format!("s{index}\n1\n")) && text.ends_with("\n8999\n9000"), "{index}: {file:?}");
        assert_eq!(file.parent(), Some(full.temp.path()));
        assert_eq!(*first_is_there, index < 8, "the ninth file takes the place of the first ({index})");
    }
    assert_eq!(full.files(), Vec::<PathBuf>::new());
    f.daemon.stop().await;

    let ask = Fixture::new(WorkspaceAccess::Ask).await;
    let f = &ask.daemon;
    f.server.push_step(long_command("ask"));
    f.server.push_step(reply("Finished."));
    let turn =
        begin_turn(&f.daemon, &f.workspace, &f.provider_id, "spill-ask", BeginTurnOpts::default()).await.unwrap();
    let card = turn.owner.next("chat:approval").await;
    let id = card.get("approvalId").and_then(Value::as_str).unwrap();
    assert!(f.daemon.approve(id, DaemonApprovalDecision::Allow, &turn.owner.document_id));
    f.daemon.wait_for_chat_idle("spill-ask").await;
    let told = tool_result_seen(&f.server.request_bodies()[1]);
    assert!(told.contains("Output truncated:") && told.contains("no retained output available"), "{told}");
    assert!(!told.contains("aiden-cmd-output-") && !told.contains("full output saved to"), "{told}");
    assert_eq!(ask.files(), Vec::<PathBuf>::new());
    f.daemon.stop().await;
}

/// rust-only: a turn that is stopped, or whose server stops, leaves no file
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_turn_leaves_no_file() {
    for by_the_person in [true, false] {
        let fixture = Fixture::new(WorkspaceAccess::Full).await;
        let f = &fixture.daemon;
        f.server.push_step(long_command("stopped"));
        f.server.push_step(hang_after("Reading"));
        let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "stopped", BeginTurnOpts::default()).await.unwrap();
        f.server.wait_for_requests(2).await;
        let [file] = &fixture.files()[..] else { panic!("one file: {:?}", fixture.files()) };
        assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
        if by_the_person {
            f.daemon.cancel_chat("stopped", "user_stop").await;
            wait_until(|| fixture.files().is_empty(), "the file to be gone").await;
        } else {
            f.daemon.stop().await;
            assert_eq!(fixture.files(), Vec::<PathBuf>::new());
        }
        f.daemon.stop().await;
    }
}

/// rust-only: the file is what the model may read, so credentials are masked in it as in the result,
/// also a stored key without a known shape
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn credentials_are_masked_in_the_file() {
    const KEY: &str = "walrus-lantern-forty-pebbles";
    let fixture = Fixture::new(WorkspaceAccess::Full).await;
    let f = &fixture.daemon;
    let models = f.dir.join("models.json");
    let text = aiden_json::to_string(&read_json_file(&models)).replace("test-only", KEY);
    atomic_json(&models, &aiden_json::parse(&text).unwrap()).unwrap();
    // Neither line is in the start or the end that the result shows.
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    fs::write(f.dir.join("log.txt"), format!("no account for {KEY}\nGITHUB_TOKEN={token}\nplain line\n")).unwrap();
    f.server.push_step(call_tool("run_command", json!({ "command": "seq 1 5000; cat log.txt; seq 1 5000" })));
    let saved: Arc<Mutex<String>> = Arc::default();
    let copy = Arc::clone(&saved);
    f.server.push_step(Box::new(move |stream, body, headers| {
        *copy.lock().unwrap() = fs::read_to_string(named_file(body)).unwrap();
        reply("Read.")(stream, body, headers);
    }));
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "masked", BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle("masked").await;
    let saved = saved.lock().unwrap().clone();
    assert!(saved.contains("\nno account for ") && saved.contains("\nplain line\n"), "the rest stays readable");
    assert!(!saved.contains(KEY) && !saved.contains(token));
    f.daemon.stop().await;
}

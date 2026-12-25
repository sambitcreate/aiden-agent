//! Behavioral oracles for `aiden run` (#1231, #1232), after main's `packages/cli/tests/run.test.mjs`:
//! the shipped binary as a real process against a loopback provider. What it prints, how it exits,
//! and what it leaves behind.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use aiden_core::SystemClock;
use aiden_hooks::{HookScope, HookService, HookServiceDeps};
use aiden_json::{Value, json};
use aiden_memory::{MemoryFactInput, MemoryProvenance, MemoryScope, MemoryStore, shared_workspace_scope_id};
use aiden_server::daemon_turns::{atomic_json, load_cli_workspaces, workspace_command};
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::process::{Child, Command};

use super::support::{MockProviderServer, StepFn, call_tool, fail, hang_after, reject, reply, reply_at_context};

mod connectors;
mod guards;
mod output;

const MODEL: [&str; 4] = ["--provider", "fake", "--model", "plain"];
/// How long a stopped run may take when a connector does not answer: its own 3 s limit, and room for a
/// busy machine.
const CLOSES: Duration = Duration::from_secs(8);
const JSON: [&str; 5] = ["--provider", "fake", "--model", "plain", "--json"];

/// The value at a `/`-separated path of object keys; `Null` when a key is missing.
fn at<'v>(value: &'v Value, path: &str) -> &'v Value {
    path.split('/').try_fold(value, |value, key| value.get(key)).unwrap_or(&Value::Null)
}

async fn until(mut condition: impl FnMut() -> bool, label: &str) {
    let waited = tokio::time::timeout(Duration::from_secs(30), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    assert!(waited.await.is_ok(), "Timed out waiting for {label}.");
}

/// A folder only this user can open, which the profile must be.
fn private_dir(dir: &Path) {
    fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
}

/// A profile, a task folder and a temp root of their own, so anything a run leaves behind shows.
struct Sandbox {
    _root: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    agent_dir: PathBuf,
    work: PathBuf,
    temp: PathBuf,
    provider: MockProviderServer,
}

/// How one run differs from the usual one.
struct Start<'a> {
    /// `None` keeps standard input open.
    task: Option<&'a str>,
    cwd: Option<&'a Path>,
    env: &'a [(&'a str, &'a str)],
}

impl Default for Start<'_> {
    fn default() -> Self {
        Self { task: Some("Do the task."), cwd: None, env: &[] }
    }
}

struct Ended {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Ended {
    fn lines(&self) -> Vec<Value> {
        self.stdout.lines().map(|line| aiden_json::parse(line).unwrap()).collect()
    }

    /// The last record: type, status and exit code.
    fn last(&self) -> (String, String, i32) {
        let last = self.lines().pop().unwrap_or(Value::Null);
        let text = |key: &str| last.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        (text("type"), text("status"), last.get("exitCode").and_then(Value::as_f64).unwrap_or(-1.0) as i32)
    }
}

impl From<Output> for Ended {
    fn from(output: Output) -> Self {
        Self {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

fn cancelled(code: i32) -> (String, String, i32) {
    ("aiden_result".to_owned(), "cancelled".to_owned(), code)
}

impl Sandbox {
    fn new(steps: Vec<StepFn>) -> Self {
        let guard = tempfile::Builder::new().prefix("aiden-run-test-").tempdir().unwrap();
        let root = fs::canonicalize(guard.path()).unwrap();
        let [home, agent_dir, work, temp] = ["home", "agent", "work", "tmp"].map(|name| {
            let dir = root.join(name);
            private_dir(&dir);
            dir
        });
        let provider = MockProviderServer::start(false);
        for step in steps {
            provider.push_step(step);
        }
        let model = |id: &str, reasoning: bool| {
            json!({
                "id": id, "name": id, "reasoning": reasoning, "contextWindow": 32_000, "maxTokens": 4_096,
                "input": ["text"], "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
                "thinkingLevelMap": { "minimal": null },
            })
        };
        let models = json!({ "providers": { "fake": {
            "api": "openai-completions",
            "baseUrl": format!("{}/v1", provider.base_url),
            "apiKey": "$AIDEN_RUN_API_KEY",
            "models": [model("plain", false), model("thinker", true)],
        } } });
        atomic_json(&agent_dir.join("models.json"), &models).unwrap();
        Self { _root: guard, root, home, agent_dir, work, temp, provider }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_aiden-server"));
        command
            .args(args)
            .current_dir(&self.work)
            .env("HOME", &self.home)
            .env("TMPDIR", &self.temp)
            .env("AIDEN_CODING_AGENT_DIR", &self.agent_dir)
            .env("AIDEN_RUN_API_KEY", "run-secret")
            .env("AIDEN_ANALYTICS", "0")
            .env("PI_OFFLINE", "1")
            .env_remove("AIDEN_HOOKS")
            .env_remove("AIDEN_CONFIG_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }

    async fn start_with(&self, args: &[&str], start: Start<'_>) -> Child {
        let mut command = self.command(&[&["run"], args].concat());
        command.envs(start.env.iter().copied());
        if let Some(cwd) = start.cwd {
            command.current_dir(cwd);
        }
        let mut child = command.spawn().unwrap();
        if let Some(task) = start.task {
            // A run that refuses its flags is gone before it reads the task.
            child.stdin.take().unwrap().write_all(task.as_bytes()).await.ok();
        }
        child
    }

    async fn start(&self, args: &[&str]) -> Child {
        self.start_with(args, Start::default()).await
    }

    async fn run(&self, args: &[&str]) -> Ended {
        finish(self.start(args).await).await
    }

    fn request(&self, index: usize) -> Value {
        self.provider.request_bodies()[index].clone()
    }

    fn tool_names(&self) -> Vec<String> {
        let tools = self.request(0).get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
        tools.iter().map(|tool| at(tool, "function/name").as_str().unwrap().to_owned()).collect()
    }

    /// Waits for `<work>/pid` to hold a process id.
    async fn pid(&self, label: &str) -> i32 {
        let file = self.work.join("pid");
        let read = || fs::read_to_string(&file).unwrap_or_default().trim().parse::<i32>().ok();
        until(|| read().is_some(), label).await;
        read().unwrap()
    }

    fn assert_nothing_left(&self) {
        assert_eq!(entries(&self.temp), Vec::<String>::new(), "the temporary state is removed");
    }

    /// Approves the folder's own hooks, as the person would at a terminal.
    async fn approve_hooks(&self, hooks: Value) {
        fs::create_dir_all(self.work.join(".aiden")).unwrap();
        let file = json!({ "hooks": hooks });
        fs::write(self.work.join(".aiden").join("hooks.json"), aiden_json::to_string(&file)).unwrap();
        let service = HookService::new(HookServiceDeps::new(self.agent_dir.join("hooks"), self.home.clone()));
        service.load().await.unwrap();
        let scope = HookScope::Workspace { workspace_root: self.work.to_string_lossy().into_owned() };
        let listed = service.list_hooks(Some(&[scope])).await.unwrap().hooks;
        assert!(!listed.is_empty());
        for hook in listed {
            assert!(service.approve_digest(&hook.id, &hook.digest).await.is_ok());
        }
        service.flush().await;
    }
}

async fn finish(child: Child) -> Ended {
    let ended = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output()).await;
    ended.expect("the run ends").unwrap().into()
}

fn send(child: &Child, signal: Signal) {
    let pid = i32::try_from(child.id().expect("the run is still there")).unwrap();
    kill_process(Pid::from_raw(pid).unwrap(), signal).unwrap();
}

fn entries(dir: &Path) -> Vec<String> {
    fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
}

/// Every file under `dir` with its content.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            let content = if path.is_dir() { Vec::new() } else { fs::read(&path).unwrap() };
            if path.is_dir() {
                pending.push(path.clone());
            }
            files.insert(path.strip_prefix(dir).unwrap().to_path_buf(), content);
        }
    }
    files
}

fn ps(pid: i32, column: &str) -> String {
    let output =
        std::process::Command::new("ps").args(["-o", &format!("{column}="), "-p", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Whether the process still runs. A zombie nobody has reaped yet does not.
fn alive(pid: i32) -> bool {
    let state = ps(pid, "stat");
    !state.is_empty() && !state.starts_with('Z')
}

/// Kills a process group a failed test would leave behind.
struct KillGroup(i32);

impl Drop for KillGroup {
    fn drop(&mut self) {
        if alive(self.0) {
            kill_process_group(Pid::from_raw(self.0).unwrap(), Signal::KILL).ok();
        }
    }
}

fn run_shell(command: &str) -> StepFn {
    call_tool("run_command", json!({ "command": command, "description": "Does a step" }))
}

/// A reply that ends for `reason`.
fn reply_ending(text: &str, reason: &'static str) -> StepFn {
    let text = text.to_owned();
    Box::new(move |stream, _, _| {
        let chunk = |delta: Value, finish: Value| {
            let choice = json!({ "index": 0, "delta": delta, "finish_reason": finish });
            let chunk = json!({ "id": "test", "object": "chat.completion.chunk", "choices": [choice] });
            format!("data: {}\n\n", aiden_json::to_string(&chunk))
        };
        let body = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}{}data: [DONE]\n\n",
            chunk(json!({ "role": "assistant", "content": text }), Value::Null),
            chunk(json!({}), Value::from(reason)),
        );
        stream.write_all(body.as_bytes()).ok();
    })
}

/// One hook for `event` that prints `output`.
fn hook_decision(event: &str, output: &Value) -> Value {
    hook(event, &format!("echo '{}'", aiden_json::to_string(output)))
}

fn hook(event: &str, command: &str) -> Value {
    json!({ event: [{ "hooks": [{ "type": "command", "command": command }] }] })
}

fn refuse_prompt() -> Value {
    hook_decision("UserPromptSubmit", &json!({ "decision": "block", "reason": "Not this task." }))
}

/// rust-only: #1231: a run prints only the answer, exits 0 and leaves nothing behind
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_prints_only_the_answer_exits_0_and_leaves_nothing_behind() {
    let sandbox = Sandbox::new(vec![run_shell("echo made > made.txt"), reply("The file is ready.")]);
    let before = snapshot(&sandbox.agent_dir);
    let child = sandbox.start_with(&MODEL, Start { task: Some("Make a file."), ..Start::default() }).await;
    let ended = finish(child).await;
    assert_eq!((ended.code, ended.stdout.as_str()), (Some(0), "The file is ready.\n"), "{}", ended.stderr);
    assert_eq!(ended.stderr, "", "nothing to warn about");
    assert_eq!(fs::read_to_string(sandbox.work.join("made.txt")).unwrap(), "made\n");
    let messages = at(&sandbox.request(0), "messages").as_array().unwrap().clone();
    assert!(aiden_json::to_string(messages.last().unwrap()).contains("Make a file."));
    assert_eq!(sandbox.provider.requests()[0].headers["authorization"], "Bearer run-secret");
    assert_eq!(snapshot(&sandbox.agent_dir), before, "the profile is untouched");
    sandbox.assert_nothing_left();
}

/// rust-only: what `aiden run` starts may open as many files as main's children can, whose Node
/// raises the limit macOS gives an app before anything runs. `serve` starts through the same `main`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_and_its_commands_are_not_held_to_a_low_open_file_limit() {
    let sandbox = Sandbox::new(vec![run_shell("ulimit -Sn > limit.txt"), reply("Done.")]);
    let direct = sandbox.command(&[&["run"], &MODEL[..]].concat());
    let direct = direct.as_std();
    let mut limited = Command::new("/bin/sh");
    limited.args(["-c", "ulimit -Sn 256; exec \"$0\" \"$@\""]).arg(direct.get_program()).args(direct.get_args());
    for (name, value) in direct.get_envs() {
        match value {
            Some(value) => limited.env(name, value),
            None => limited.env_remove(name),
        };
    }
    limited.current_dir(&sandbox.work).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = limited.kill_on_drop(true).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"Look at the limit.").await.unwrap();
    let ended = finish(child).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    let limit = fs::read_to_string(sandbox.work.join("limit.txt")).unwrap();
    assert!(limit.trim().parse::<u64>().unwrap() > 256, "the raised limit reaches the command: {limit}");
}

/// rust-only: #1231: --json prints the session, its messages and one final result
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn json_prints_the_session_its_messages_and_one_final_result() {
    let sandbox = Sandbox::new(vec![run_shell("echo hi"), reply("All done.")]);
    let ended = sandbox.run(&JSON).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    let lines = ended.lines();
    let of = |kind: &str| lines.iter().filter(|line| at(line, "type").as_str() == Some(kind)).collect::<Vec<_>>();
    assert_eq!(at(&lines[0], "type").as_str(), Some("session"));
    assert_eq!(at(&lines[0], "cwd").as_str(), sandbox.work.to_str());
    let roles: Vec<_> = of("message_end").iter().map(|line| at(line, "message/role").as_str().unwrap()).collect();
    assert_eq!(roles, ["system", "user", "assistant", "toolResult", "assistant"]);
    let started = of("tool_execution_start");
    assert_eq!(started.len(), 1);
    assert_eq!(at(started[0], "toolName").as_str(), Some("run_command"));
    assert_eq!(at(started[0], "args/command").as_str(), Some("echo hi"));
    assert_eq!(of("aiden_result").len(), 1);
    let usage = json!({ "input": 20, "output": 8, "cacheRead": 0, "cacheWrite": 0, "cost": 0 });
    assert_eq!(
        *lines.last().unwrap(),
        json!({ "type": "aiden_result", "status": "completed", "exitCode": 0, "text": "All done.", "usage": usage })
    );
}

/// rust-only: #1231: a passing provider failure is retried, which --json shows, and one that lasts fails the run
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_retries_a_passing_provider_failure_and_fails_on_a_lasting_one() {
    let settings = json!({ "retry": { "maxRetries": 1, "baseDelayMs": 1 } });
    let retries = |run: &Ended| -> Vec<(String, Value)> {
        let records = run.lines();
        let kinds =
            records.iter().map(|line| (at(line, "type").as_str().unwrap().to_owned(), at(line, "success").clone()));
        kinds.filter(|(kind, _)| kind.starts_with("auto_retry")).collect()
    };
    let started = ("auto_retry_start".to_owned(), Value::Null);

    let passing = Sandbox::new(vec![fail("529 Overloaded", "Overloaded"), reply("It works.")]);
    atomic_json(&passing.agent_dir.join("settings.json"), &settings).unwrap();
    let run = passing.run(&JSON).await;
    assert_eq!((run.code, run.last().1.as_str()), (Some(0), "completed"), "{}", run.stderr);
    assert_eq!(retries(&run), [started.clone(), ("auto_retry_end".to_owned(), Value::Bool(true))]);
    assert_eq!(passing.provider.request_bodies().len(), 2);

    let lasting = Sandbox::new(vec![fail("529 Overloaded", "Overloaded"), fail("529 Overloaded", "Overloaded")]);
    atomic_json(&lasting.agent_dir.join("settings.json"), &settings).unwrap();
    let run = lasting.run(&JSON).await;
    assert_eq!((run.code, run.last().2), (Some(1), 1));
    assert_eq!(retries(&run), [started, ("auto_retry_end".to_owned(), Value::Bool(false))]);
    assert_eq!(lasting.provider.request_bodies().len(), 2);
}

/// rust-only: #1231: a run that does not finish its answer exits 1 and says why
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_does_not_finish_its_answer_exits_1_and_says_why() {
    type Case = (fn() -> StepFn, &'static str);
    let cases: [Case; 3] = [
        (reject, "Rejected"),
        (|| reply_ending("Half an ans", "length"), "cut off"),
        (|| reply_ending("", "stop"), "no final answer"),
    ];
    for (step, reason) in cases {
        let sandbox = Sandbox::new(vec![step(), step()]);
        let ended = sandbox.run(&MODEL).await;
        assert_eq!(ended.code, Some(1), "{reason}");
        assert_eq!(ended.stdout, "", "an unfinished answer is never printed as the answer");
        assert!(ended.stderr.contains(reason), "{reason}: {}", ended.stderr);
        sandbox.assert_nothing_left();
        let ended = sandbox.run(&JSON).await;
        assert_eq!(ended.last(), ("aiden_result".to_owned(), "failed".to_owned(), 1));
        assert!(at(ended.lines().last().unwrap(), "error").as_str().unwrap().contains(reason), "{reason}");
    }
}

/// rust-only: #1231: an AGENTS.md too long to use whole is reported once
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_md_too_long_to_use_whole_is_reported_once() {
    let sandbox = Sandbox::new(vec![call_tool("list_dir", json!({ "path": "." })), reply("Done.")]);
    fs::write(sandbox.work.join("AGENTS.md"), "Use tabs.\n".repeat(40_000)).unwrap();
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert_eq!(ended.stderr.matches("aiden: This workspace's AGENTS.md is ").count(), 1, "{}", ended.stderr);
    let sent = aiden_json::to_string(&sandbox.request(0));
    let used = sent.matches("Use tabs.").count();
    assert!((1_000..1_700).contains(&used), "{used} of 40000 lines were sent");
}

/// rust-only: #1231: bad input is refused before any request
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_input_is_refused_before_any_request() {
    let sandbox = Sandbox::new(Vec::new());
    let full = sandbox.root.join("full");
    fs::create_dir(&full).unwrap();
    fs::write(full.join("keep.txt"), "keep").unwrap();
    let with = |extra: &[&'static str]| [&MODEL[..], extra].concat();
    let state = [&MODEL[..], &["--state-dir", full.to_str().unwrap()]].concat();
    let cases: [(Vec<&str>, &str, &str); 14] = [
        (vec!["--model", "plain"], "Go", "Usage: aiden run"),
        (vec!["--provider", "fake"], "Go", "Usage: aiden run"),
        (with(&["--provider", "fake"]), "Go", "Usage: aiden run"),
        (with(&["--bogus"]), "Go", "Usage: aiden run"),
        (with(&["fix it"]), "Go", "Usage: aiden run"),
        (with(&["--command-timeout", "0"]), "Go", "--command-timeout"),
        (with(&["--command-timeout", "ten"]), "Go", "--command-timeout"),
        (state, "Go", "new or empty folder"),
        (with(&["--state-dir", "."]), "Go", "new or empty folder"),
        (with(&[]), " \n", "standard input"),
        (vec!["--provider", "fake", "--model", "missing"], "Go", "fake/missing"),
        (vec!["--provider", "nobody", "--model", "plain"], "Go", "nobody/plain"),
        (with(&["--thinking", "high"]), "Go", "Supported: off."),
        (
            vec!["--provider", "fake", "--model", "thinker", "--thinking", "minimal"],
            "Go",
            "Supported: off, low, medium, high.",
        ),
    ];
    for (args, task, reason) in cases {
        let ended = finish(sandbox.start_with(&args, Start { task: Some(task), ..Start::default() }).await).await;
        assert_eq!((ended.code, ended.stdout.as_str()), (Some(1), ""), "{args:?}");
        assert!(ended.stderr.contains(reason), "{args:?}: {}", ended.stderr);
    }
    assert_eq!(sandbox.provider.request_count(), 0);
    assert_eq!(entries(&full), ["keep.txt"]);
    sandbox.assert_nothing_left();
}

/// rust-only: #1231: --thinking reaches the provider, and --help needs no task
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thinking_reaches_the_provider_and_help_needs_no_task() {
    let sandbox = Sandbox::new(Vec::new());
    let ended = sandbox.run(&["--provider=fake", "--model=thinker", "--thinking=high"]).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert_eq!(at(&sandbox.request(0), "reasoning_effort").as_str(), Some("high"));

    // Without the flag, the profile's own default applies.
    atomic_json(&sandbox.agent_dir.join("settings.json"), &json!({ "defaultThinkingLevel": "low" })).unwrap();
    let ended = sandbox.run(&["--provider=fake", "--model=thinker"]).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert_eq!(at(&sandbox.request(1), "reasoning_effort").as_str(), Some("low"));

    // What it says about this very model comes first.
    let own = json!({ "defaultThinkingLevel": "low", "modelThinkingLevels": { "fake/thinker": "high" } });
    atomic_json(&sandbox.agent_dir.join("settings.json"), &own).unwrap();
    let ended = sandbox.run(&["--provider=fake", "--model=thinker"]).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert_eq!(at(&sandbox.request(2), "reasoning_effort").as_str(), Some("high"));

    let help = finish(sandbox.start_with(&["--help"], Start { task: None, ..Start::default() }).await).await;
    assert_eq!(help.code, Some(0));
    assert!(help.stdout.starts_with("Usage: aiden run --provider"), "{}", help.stdout);
}

/// rust-only: #1231: --command-timeout stops a long command and tells the model the limit
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_timeout_stops_a_long_command_and_tells_the_model_the_limit() {
    let sandbox = Sandbox::new(vec![run_shell("sleep 30"), reply("It timed out.")]);
    let ended = sandbox.run(&[&MODEL[..], &["--command-timeout", "1"]].concat()).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert!(aiden_json::to_string(&sandbox.request(0)).contains("A command is stopped after 1 second."));
    assert!(aiden_json::to_string(&sandbox.request(1)).contains("Command timed out"));
}

/// The one session journal under a kept state folder, as its message roles.
fn journal_roles(state: &Path) -> Vec<String> {
    let journals = state.join("daemon-chats").join("journals");
    let names: Vec<_> = entries(&journals).into_iter().filter(|name| name.ends_with(".jsonl")).collect();
    assert_eq!(names.len(), 1, "{names:?}");
    let text = fs::read_to_string(journals.join(&names[0])).unwrap();
    let mut roles = Vec::new();
    for line in text.lines() {
        let line = aiden_json::parse(line).unwrap();
        for write in line.as_array().cloned().unwrap_or_else(|| vec![line]) {
            if let Some(role) = write.get("message").and_then(|message| message.get("role")).and_then(Value::as_str) {
                roles.push(role.to_owned());
            }
        }
    }
    roles
}

/// rust-only: #1231: --state-dir keeps the session journal
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_dir_keeps_the_session_journal() {
    use std::os::unix::fs::PermissionsExt as _;
    let sandbox = Sandbox::new(Vec::new());
    let state = sandbox.root.join("logs").join("state");
    let ended = sandbox.run(&[&MODEL[..], &["--state-dir", state.to_str().unwrap()]].concat()).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert_eq!(journal_roles(&state), ["user", "assistant"]);
    assert_eq!(fs::metadata(&state).unwrap().permissions().mode() & 0o077, 0);
    sandbox.assert_nothing_left();
}

/// rust-only: #1231: --state-dir keeps a readable journal however the run was ended
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_dir_keeps_a_readable_journal_however_the_run_was_ended() {
    for signal in [Signal::TERM, Signal::KILL] {
        let sandbox = Sandbox::new(vec![run_shell("echo one"), hang_after("Still going")]);
        let state = sandbox.root.join("state");
        let child = sandbox.start(&[&MODEL[..], &["--state-dir", state.to_str().unwrap()]].concat()).await;
        sandbox.provider.wait_for_requests(2).await;
        send(&child, signal);
        finish(child).await;
        let roles = journal_roles(&state);
        assert!(roles.iter().any(|role| role == "toolResult"), "{signal:?} kept {roles:?}");
    }
}

/// rust-only: #1231: SIGTERM ends a run at any point with 143 and nothing left running
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_while_the_run_waits_for_its_task() {
    let sandbox = Sandbox::new(Vec::new());
    let mut child = sandbox.start_with(&JSON, Start { task: None, ..Start::default() }).await;
    let mut stdin = child.stdin.take().unwrap();
    // More than a pipe holds, so the write ends only once the run is reading.
    stdin.write_all(&vec![b'a'; 1024 * 1024]).await.unwrap();
    send(&child, Signal::TERM);
    let ended = finish(child).await;
    assert_eq!(ended.code, Some(143), "{}", ended.stderr);
    assert_eq!(ended.last(), cancelled(143), "it stopped in order");
    assert_eq!(sandbox.provider.request_count(), 0);
    sandbox.assert_nothing_left();
}

/// rust-only: #1231: SIGTERM ends a run at any point (while the model streams)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_while_the_model_streams() {
    let sandbox = Sandbox::new(vec![hang_after("Thinking about")]);
    let child = sandbox.start(&JSON).await;
    sandbox.provider.wait_for_requests(1).await;
    send(&child, Signal::TERM);
    let ended = finish(child).await;
    assert_eq!(ended.code, Some(143), "{}", ended.stderr);
    assert_eq!(ended.last(), cancelled(143));
    sandbox.assert_nothing_left();
}

/// rust-only: #1231: SIGTERM ends a run at any point (while a command runs)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_while_a_command_runs() {
    let sandbox = Sandbox::new(vec![run_shell("sleep 60 & echo $! > pid; wait")]);
    let child = sandbox.start(&MODEL).await;
    let command = sandbox.pid("the command").await;
    send(&child, Signal::TERM);
    let ended = finish(child).await;
    assert_eq!(ended.code, Some(143), "{}", ended.stderr);
    assert_eq!(sandbox.provider.request_count(), 1, "nothing is asked of the model after the stop");
    assert!(!alive(command));
    sandbox.assert_nothing_left();
}

/// rust-only: #1231: SIGINT and SIGHUP exit with their own codes
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigint_and_sighup_exit_with_their_own_codes() {
    for (signal, code) in [(Signal::INT, 130), (Signal::HUP, 129)] {
        let sandbox = Sandbox::new(vec![hang_after("Working")]);
        let child = sandbox.start(&MODEL).await;
        sandbox.provider.wait_for_requests(1).await;
        send(&child, signal);
        assert_eq!(finish(child).await.code, Some(code));
        sandbox.assert_nothing_left();
    }
}

/// Stops a run twice while something that ignores the polite stop holds the first one.
async fn stop_twice(sandbox: &Sandbox, label: &str) {
    let child = sandbox.start(&JSON).await;
    let group = sandbox.pid(label).await;
    let _cleanup = KillGroup(group);
    send(&child, Signal::TERM);
    tokio::time::sleep(Duration::from_millis(100)).await;
    send(&child, Signal::TERM);
    let ended = finish(child).await;
    assert_eq!(ended.code, Some(143), "{}", ended.stderr);
    assert_ne!(ended.last().0, "aiden_result", "the second signal does not wait for {label}");
    until(|| !alive(group), &format!("{label} to be killed")).await;
    sandbox.assert_nothing_left();
}

/// rust-only: #1231: a second signal exits at once and leaves nothing behind (while a command runs)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_signal_kills_the_command() {
    stop_twice(&Sandbox::new(vec![run_shell("trap '' TERM; echo $$ > pid; sleep 60")]), "the command").await;
}

/// rust-only: #1232: a second signal exits at once and leaves nothing behind (while an approved hook runs)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_signal_kills_an_approved_hook() {
    let sandbox = Sandbox::new(vec![run_shell("echo hi"), reply("Done.")]);
    sandbox.approve_hooks(hook("PreToolUse", "trap '' TERM; echo $$ > pid; sleep 60")).await;
    stop_twice(&sandbox, "the hook").await;
}

/// rust-only: #1231: a server the task leaves in the background outlives the run
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_the_task_leaves_in_the_background_outlives_the_run() {
    let sandbox = Sandbox::new(vec![run_shell("sleep 60 > /dev/null 2>&1 & echo $! > pid"), reply("It is up.")]);
    let ended = sandbox.run(&MODEL).await;
    let server = sandbox.pid("the server").await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert!(alive(server));
    kill_process(Pid::from_raw(server).unwrap(), Signal::KILL).unwrap();
}

/// rust-only: #1231: a signal while an MCP server connects still ends in order
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signal_while_an_mcp_server_connects_still_ends_in_order() {
    let sandbox = Sandbox::new(Vec::new());
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", silent.local_addr().unwrap());
    let servers = json!([{ "id": "silent", "name": "Silent", "enabled": true, "transport": "http", "url": url }]);
    atomic_json(&sandbox.agent_dir.join("aiden-mcp.json"), &servers).unwrap();
    let child = sandbox.start(&JSON).await;
    let connected = tokio::time::timeout(Duration::from_secs(30), async {
        let (mut stream, _) = silent.accept().await.unwrap();
        stream.read_u8().await.unwrap();
        stream
    });
    let _open = connected.await.expect("the connection");
    send(&child, Signal::TERM);
    let ended = tokio::time::timeout(CLOSES, finish(child)).await.expect("the run waits for no connector");
    assert_eq!(ended.code, Some(143), "{}", ended.stderr);
    assert_eq!(ended.last(), cancelled(143));
    assert_eq!(ended.stderr, "", "a server the person stopped waiting for is not a problem");
    assert_eq!(sandbox.provider.request_count(), 0);
}

/// rust-only: #1231: a run leaves retired MCP servers in the profile's list
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_leaves_retired_mcp_servers_in_the_profiles_list() {
    let sandbox = Sandbox::new(Vec::new());
    let file = sandbox.agent_dir.join("aiden-mcp.json");
    let old =
        json!([{ "id": "old", "name": "Old", "enabled": true, "transport": "sse", "url": "https://old.example/sse" }]);
    atomic_json(&file, &old).unwrap();
    let before = fs::read(&file).unwrap();
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert_eq!(fs::read(&file).unwrap(), before);
}

fn keep_little(sandbox: &Sandbox) {
    let settings = json!({ "compaction": { "keepRecentTokens": 1 } });
    atomic_json(&sandbox.agent_dir.join("settings.json"), &settings).unwrap();
}

/// rust-only: #1231: a full context is summarized only when the run goes on
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_context_is_not_summarized_after_the_final_answer() {
    let list = call_tool("list_dir", json!({ "path": "." }));
    let sandbox = Sandbox::new(vec![list, reply_at_context("The answer.", 31_000)]);
    keep_little(&sandbox);
    let ended = sandbox.run(&MODEL).await;
    assert_eq!((ended.code, ended.stdout.as_str()), (Some(0), "The answer.\n"), "{}", ended.stderr);
    assert_eq!(sandbox.provider.request_count(), 2);
}

/// rust-only: #1231: a full context is summarized before a Stop hook's next request
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_context_is_summarized_before_a_stop_hooks_next_request() {
    let list = call_tool("list_dir", json!({ "path": "." }));
    let steps = vec![list, reply_at_context("The answer.", 31_000), reply("A summary."), reply("Checked.")];
    let sandbox = Sandbox::new(steps);
    keep_little(&sandbox);
    let again = aiden_json::to_string(&json!({ "decision": "block", "reason": "Check it once more." }));
    sandbox.approve_hooks(hook("Stop", &format!("[ -e asked ] || {{ touch asked; echo '{again}'; }}"))).await;
    let ended = sandbox.run(&JSON).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    let lines = ended.lines();
    assert_eq!(at(lines.last().unwrap(), "text").as_str(), Some("Checked."));
    assert_eq!(sandbox.provider.request_count(), 4);
    let compactions: Vec<_> = lines
        .iter()
        .filter_map(|line| at(line, "type").as_str().filter(|kind| kind.starts_with("compaction_")))
        .collect();
    assert_eq!(compactions, ["compaction_start", "compaction_end"]);
    let written = lines.iter().find_map(|line| line.get("result")).unwrap();
    assert_eq!(at(written, "usage/input").as_f64(), Some(10.0), "what the summary cost: {written:?}");
    let size = |key: &str| at(written, key).as_f64().unwrap();
    assert!(size("estimatedTokensAfter") > 0.0 && size("estimatedTokensAfter") < size("tokensBefore"), "{written:?}");
    let last = aiden_json::to_string(&sandbox.request(3));
    assert!(last.contains("A summary.") && last.contains("Check it once more."), "{last}");
}

/// rust-only: #1231: a run offers no tools that draw for a person
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_offers_no_tools_that_draw_for_a_person() {
    let sandbox = Sandbox::new(vec![call_tool("render_ui", json!({ "title": "T", "markup": "x" })), reply("Done.")]);
    assert_eq!(sandbox.run(&MODEL).await.code, Some(0));
    let names = sandbox.tool_names();
    assert!(names.iter().any(|name| name == "run_command"));
    assert!(!names.iter().any(|name| name.starts_with("render_")), "{names:?}");
    assert!(aiden_json::to_string(&sandbox.request(1)).contains("Unknown tool: render_ui"));
}

/// rust-only: #1231: a signal while the result is still being read ends the run as that signal
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signal_while_the_result_is_still_being_read_ends_the_run_as_that_signal() {
    for args in [&MODEL[..], &JSON[..]] {
        // More than the pipe holds, so the result waits for its reader.
        let sandbox = Sandbox::new(vec![reply(&"word ".repeat(400_000))]);
        let child = sandbox.start(args).await;
        sandbox.provider.wait_for_requests(1).await;
        // The state goes once the turn is over, right before the result is written.
        until(|| entries(&sandbox.temp).is_empty(), "the turn to end").await;
        send(&child, Signal::TERM);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let ended = finish(child).await;
        assert_eq!(ended.code, Some(143), "{args:?}");
        if args.contains(&"--json") {
            assert_eq!(ended.last(), cancelled(143));
        }
    }
}

/// rust-only: #1231: a reader that closes early makes the run fail, not pass
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reader_that_closes_early_makes_the_run_fail_not_pass() {
    let sandbox = Sandbox::new(vec![run_shell("sleep 60")]);
    let mut child = sandbox.start(&JSON).await;
    child.stdout.take().unwrap().read_u8().await.unwrap();
    let ended = finish(child).await;
    assert_eq!(ended.code, Some(1), "{}", ended.stderr);
    sandbox.assert_nothing_left();
}

/// rust-only: #1231: an answer nobody is there to read is a failure
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_nobody_is_there_to_read_is_a_failure() {
    let sandbox = Sandbox::new(Vec::new());
    let mut child = sandbox.start(&MODEL).await;
    drop(child.stdout.take());
    let ended = finish(child).await;
    assert_eq!((ended.code, ended.stderr.as_str()), (Some(1), ""));
    sandbox.assert_nothing_left();
}

/// rust-only: #1231: the person's approved hooks still guard a run (a hook that asks is refused at once)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_that_asks_is_refused_at_once() {
    let sandbox = Sandbox::new(vec![run_shell("touch ran"), reply("I was refused.")]);
    let ask = json!({ "hookSpecificOutput": {
        "hookEventName": "PreToolUse", "permissionDecision": "ask", "permissionDecisionReason": "Needs a look.",
    } });
    sandbox.approve_hooks(hook_decision("PreToolUse", &ask)).await;
    let before = snapshot(&sandbox.agent_dir);
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    let answer = aiden_json::to_string(&sandbox.request(1));
    assert!(answer.contains("Needs a look.") && answer.contains("No one is here to approve it"), "{answer}");
    assert!(!sandbox.work.join("ran").exists());
    assert_eq!(snapshot(&sandbox.agent_dir), before, "the hook ran from a copy of the store");
}

/// rust-only: #1231: the person's approved hooks still guard a run (a refused prompt fails the run)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_that_refuses_the_prompt_fails_the_run() {
    let sandbox = Sandbox::new(Vec::new());
    sandbox.approve_hooks(refuse_prompt()).await;
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(1));
    assert!(ended.stderr.contains("Not this task."), "{}", ended.stderr);
    assert_eq!(sandbox.provider.request_count(), 0);
}

/// rust-only: #1232: a hook store or project file that can't be used fails the run
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hooks_that_cannot_be_used_fail_the_run() {
    // Every tool would be refused and the prompt's own hook skipped, so a reply would look like success.
    for file in ["agent/hooks/hooks-trust.json", "work/.aiden/hooks.json"] {
        let sandbox = Sandbox::new(Vec::new());
        sandbox.approve_hooks(refuse_prompt()).await;
        assert!(sandbox.root.join(file).exists(), "{file}");
        fs::write(sandbox.root.join(file), "{ not json").unwrap();
        let ended = sandbox.run(&MODEL).await;
        assert_eq!((ended.code, ended.stdout.as_str()), (Some(1), ""), "{file}");
        assert!(ended.stderr.contains("hook"), "{file}: {}", ended.stderr);
        assert_eq!(sandbox.provider.request_count(), 0, "{file}");
        sandbox.assert_nothing_left();
    }
}

/// rust-only: #1231: file tools can't change the profile's trust files from a folder above it
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_tools_cannot_change_the_profiles_trust_files_from_a_folder_above_it() {
    let files = [
        "agent/subagent-agents-trust.json",
        "agent/watchdog-guidance-trust.json",
        "agent/subagent-memory/a.md",
        "agent/hooks/hooks-trust.json",
    ];
    let mut steps: Vec<StepFn> =
        files.iter().map(|path| call_tool("write_file", json!({ "path": *path, "content": "{}" }))).collect();
    steps.push(reply("I was refused."));
    let sandbox = Sandbox::new(steps);
    let start = Start { cwd: Some(&sandbox.root), ..Start::default() };
    let ended = finish(sandbox.start_with(&MODEL, start).await).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    for path in files {
        assert!(!sandbox.root.join(path).exists(), "{path}");
    }
}

/// rust-only: #1231: a run neither reads nor writes memory
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_neither_reads_nor_writes_memory() {
    let sandbox = Sandbox::new(Vec::new());
    let root = sandbox.agent_dir.join("shared-memory");
    let store = MemoryStore::new(root.clone(), Arc::new(SystemClock::new()));
    store
        .put(MemoryFactInput {
            scope: MemoryScope::workspace(shared_workspace_scope_id(&sandbox.work)),
            text: "Prefers metric units".to_owned(),
            always_on: true,
            provenance: MemoryProvenance::UserEdit { source_id: "settings".to_owned() },
            id: None,
            confidence: None,
            expires_at: None,
            supersedes_id: None,
        })
        .unwrap();
    drop(store);
    let before = snapshot(&root);
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert!(!aiden_json::to_string(&sandbox.request(0)).contains("metric units"));
    let names = sandbox.tool_names();
    assert!(!names.iter().any(|name| name.contains("memor") || name.contains("_fact")), "{names:?}");
    assert_eq!(snapshot(&root), before);
}

/// rust-only: #1231: a run sends no analytics, with consent on file
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_sends_no_analytics_with_consent_on_file() {
    let sandbox = Sandbox::new(Vec::new());
    let consent = json!({ "enabled": true, "installId": "3f0c7a52-5a0e-4b52-9d4b-0c8f2f6f1a11" });
    atomic_json(&sandbox.agent_dir.join("aiden-analytics.json"), &consent).unwrap();
    let before = snapshot(&sandbox.agent_dir);
    // Debug mode prints every event instead of sending it.
    let env = [("AIDEN_ANALYTICS", ""), ("AIDEN_ANALYTICS_DEBUG", "1")];
    let ended = finish(sandbox.start_with(&MODEL, Start { env: &env, ..Start::default() }).await).await;
    assert_eq!((ended.code, ended.stderr.as_str()), (Some(0), ""));
    assert_eq!(snapshot(&sandbox.agent_dir), before);
}

/// rust-only: #1231: runs work beside a server on the same profile and beside each other
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_work_beside_a_server_on_the_same_profile_and_beside_each_other() {
    let sandbox = Sandbox::new(Vec::new());
    let other = sandbox.root.join("other");
    private_dir(&other);
    let started: Ended = sandbox.command(&["serve", "--daemon", "--no-remote"]).output().await.unwrap().into();
    assert_eq!(started.code, Some(0), "{}", started.stderr);
    let first = sandbox.start(&MODEL).await;
    let second = sandbox.start_with(&MODEL, Start { cwd: Some(&other), ..Start::default() }).await;
    let (first, second) = tokio::join!(finish(first), finish(second));
    let stopped: Ended = sandbox.command(&["serve", "stop"]).output().await.unwrap().into();
    assert_eq!(stopped.code, Some(0), "{}", stopped.stderr);
    for ended in [first, second] {
        assert_eq!((ended.code, ended.stdout.as_str()), (Some(0), "Done\n"), "{}", ended.stderr);
    }
    assert!(load_cli_workspaces(&sandbox.agent_dir).unwrap().is_empty());
    let kept = snapshot(&sandbox.agent_dir);
    let journals: Vec<_> = kept.keys().filter(|path| path.extension().is_some_and(|ext| ext == "jsonl")).collect();
    assert!(journals.is_empty(), "{journals:?}");
}

/// rust-only: #1231: a workspace the person limited in the profile stays limited there
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_grants_full_access_only_in_its_own_state() {
    let sandbox = Sandbox::new(vec![run_shell("touch ran"), reply("Done.")]);
    let folder = sandbox.work.to_str().unwrap();
    let added = workspace_command(&sandbox.agent_dir, &["add", folder]).unwrap();
    let before = snapshot(&sandbox.agent_dir);
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert!(sandbox.work.join("ran").exists());
    assert_eq!(snapshot(&sandbox.agent_dir), before);
    assert_eq!(load_cli_workspaces(&sandbox.agent_dir).unwrap()[0].access, added.access);
}

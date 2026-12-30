//! Stopping the real `aiden serve` while it works (`serveOwned`'s `finally` in
//! packages/cli/src/serve.ts, the signals in serve-command.ts).

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::time::Duration;

use aiden_server::serve_lifetime::atomic_json;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt as _;
use tokio::time::{Instant, sleep, timeout};

use crate::e2e::{open_remote_https_request, pair_phone, remote_https_post_with_headers};
use crate::http_mcp::{HttpMcp, Mcp};
use crate::support::{ForegroundServer, Sandbox, is_process_running, parse_cli_json};

const PARTIAL: &str = "The first half of the answer";

/// What the model does with the turn. Everything else it is asked gets a short whole answer.
#[derive(Clone)]
enum Answer {
    /// Says [`PARTIAL`] and never finishes.
    Half,
    Run(String),
    /// Reads what this command says, then goes on like [`Self::Half`].
    RunThenHalf(String),
    /// Answers in full once this connector has its event stream open.
    Whole(HttpMcp),
}

fn start_model(answer: Answer) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let answer = answer.clone();
            std::thread::spawn(move || drop(serve_model(stream, &answer)));
        }
    });
    port
}

fn serve_model(mut stream: TcpStream, answer: &Answer) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
    let is_turn = asked["tools"].is_array();
    let has_run = asked["messages"].as_array().is_some_and(|said| said.iter().any(|message| message["role"] == "tool"));
    let chunk = |delta: Value, finish: Value| {
        let choice = json!({ "index": 0, "delta": delta, "finish_reason": finish });
        format!("data: {}\n\n", json!({ "id": "1", "object": "chat.completion.chunk", "choices": [choice] }))
    };
    let calls = |command: &str| {
        let arguments = json!({ "command": command }).to_string();
        let call = json!({
            "index": 0, "id": "call_1", "type": "function",
            "function": { "name": "run_command", "arguments": arguments }
        });
        json!({ "role": "assistant", "tool_calls": [call] })
    };
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")?;
    let (delta, finish) = match answer {
        _ if !is_turn => (json!({ "role": "assistant", "content": "Title" }), "stop"),
        Answer::Whole(connector) => {
            assert!(connector.wait_for_a_stream(), "the connector's stream is open");
            (json!({ "role": "assistant", "content": "All of it" }), "stop")
        }
        Answer::RunThenHalf(command) if !has_run => (calls(command), "tool_calls"),
        Answer::Half | Answer::RunThenHalf(_) => {
            stream.write_all(chunk(json!({ "role": "assistant", "content": PARTIAL }), Value::Null).as_bytes())?;
            stream.flush()?;
            // Open until the server hangs up.
            stream.read_to_end(&mut Vec::new())?;
            return Ok(());
        }
        Answer::Run(command) => (calls(command), "tool_calls"),
    };
    let end = format!("{}{}data: [DONE]\n\n", chunk(delta, Value::Null), chunk(json!({}), Value::from(finish)));
    stream.write_all(end.as_bytes())
}

/// A server that answers a phone's message in `project`.
struct Working {
    sandbox: Sandbox,
    server: ForegroundServer,
    port: u16,
    phone: String,
    chat_id: String,
    stream_id: String,
    project: PathBuf,
}

impl Working {
    async fn on(answer: impl FnOnce(&std::path::Path) -> Answer) -> Self {
        let mut sandbox = Sandbox::new("aiden-serve-stopping-");
        sandbox.stop_server_on_drop();
        let temp = sandbox.root_path.join("tmp");
        fs::create_dir_all(&temp).unwrap();
        sandbox.env = sandbox.env.clone().with("TMPDIR", temp.to_str().unwrap());
        let project = sandbox.root_path.join("project");
        fs::create_dir_all(&project).unwrap();
        let answer = answer(&project);
        if let Answer::Whole(connector) = &answer {
            connector.connect(&sandbox.agent_dir);
        }
        let port = start_model(answer);
        let model = json!({
            "id": "test", "name": "Test", "api": "openai-completions", "contextWindow": 32000, "maxTokens": 4096
        });
        let provider = json!({
            "api": "openai-completions", "baseUrl": format!("http://127.0.0.1:{port}/v1"), "apiKey": "test-key",
            "models": [model]
        });
        atomic_json(&sandbox.agent_dir.join("models.json"), &json!({ "providers": { "local": provider } })).unwrap();
        let server =
            sandbox.start_foreground(&["serve", "--no-pair", "--no-bonjour"], None, "Aiden Remote listening").await;
        let workspace = parse_cli_json(&sandbox.run_cli(&["workspace", "add", project.to_str().unwrap()], None));
        let workspace = workspace["id"].as_str().unwrap();
        let _ = parse_cli_json(&sandbox.run_cli(&["workspace", "access", workspace, "full"], None));
        let status = parse_cli_json(&sandbox.run_cli(&["remote", "status"], None));
        let port = u16::try_from(status["lanPort"].as_u64().unwrap()).unwrap();
        let phone = pair_phone(&sandbox, port).await;
        let post = async |path: &str, key: &str, body: Value| {
            let headers = [("Idempotency-Key", key)];
            let body = body.to_string();
            let (status, answer) =
                remote_https_post_with_headers(&sandbox.agent_dir, port, path, Some(&phone), &headers, &body).await;
            assert!(matches!(status, 201 | 202), "{path}: {status} {answer}");
            serde_json::from_str::<Value>(&answer).unwrap()
        };
        let chat = json!({ "workspaceId": workspace, "providerId": "local", "modelId": "test" });
        let chat = post("/api/aiden/v1/chats", "stopping-create-0001", chat).await;
        let chat_id = chat["id"].as_str().unwrap().to_owned();
        let turns = format!("/api/aiden/v1/chats/{chat_id}/turns");
        let turn = post(&turns, "stopping-turn-0001", json!({ "text": "Work on this" })).await;
        let stream_id = turn["streamId"].as_str().unwrap().to_owned();
        Self { sandbox, server, port, phone, chat_id, stream_id, project }
    }

    /// Returns once the phone, which follows the answer, was sent `text`.
    async fn until_the_phone_reads(&self, text: &str) {
        let path = format!("/api/aiden/v1/streams/{}/events", self.stream_id);
        let agent_dir = &self.sandbox.agent_dir;
        let mut events =
            open_remote_https_request(agent_dir, self.port, "GET", &path, Some(&self.phone), &[], None).await;
        let mut seen = Vec::new();
        let read = async {
            while !String::from_utf8_lossy(&seen).contains(text) {
                assert_ne!(events.read_buf(&mut seen).await.unwrap(), 0, "the stream ended");
            }
        };
        let arrived = timeout(Duration::from_secs(10), read).await;
        assert!(arrived.is_ok(), "{}\n{}", self.server.stderr(), String::from_utf8_lossy(&seen));
    }

    /// The chat's messages as the stopped server left them on disk.
    fn saved_messages(&self) -> Vec<Value> {
        fn find(dir: PathBuf, chat_id: &str) -> Option<Value> {
            fs::read_dir(dir).into_iter().flatten().flatten().find_map(|entry| {
                if entry.path().is_dir() {
                    return find(entry.path(), chat_id);
                }
                let saved: Value = serde_json::from_slice(&fs::read(entry.path()).ok()?).ok()?;
                (saved["id"] == chat_id && saved["messages"].is_array()).then_some(saved)
            })
        }
        let chat = find(self.sandbox.agent_dir.join("daemon-chats"), &self.chat_id).expect("the chat is saved");
        chat["messages"].as_array().unwrap().clone()
    }

    async fn until(&self, what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what}\n{}", self.server.stderr());
            sleep(Duration::from_millis(10)).await;
        }
    }

    /// The files with the whole output of long commands.
    fn saved_outputs(&self) -> Vec<PathBuf> {
        let files = fs::read_dir(self.sandbox.root_path.join("tmp")).unwrap().map(|entry| entry.unwrap().path());
        files.filter(|path| path.to_string_lossy().contains("/aiden-cmd-output-")).collect()
    }

    fn project_file(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.project.join(name)).ok().filter(|text| text.ends_with('\n'))
    }
}

/// serve.ts `finally`: a stop in the middle of an answer keeps the half that arrived and ends cleanly
#[tokio::test(flavor = "multi_thread")]
async fn stopping_in_the_middle_of_an_answer_keeps_what_arrived() {
    let mut working = Working::on(|_| Answer::Half).await;
    let socket = working.sandbox.agent_dir.join("serve.sock");
    assert!(socket.exists());
    working.until_the_phone_reads(PARTIAL).await;
    working.server.send_sigterm();
    let status = working.server.wait_exit().await;
    assert!(status.success(), "{status}: {}", working.server.stderr());
    assert!(!socket.exists());
    assert!(!working.server.stderr().contains("Stopping"), "{}", working.server.stderr());

    let messages = working.saved_messages();
    let answer = messages.last().unwrap();
    assert_eq!((answer["role"].as_str(), answer["content"].as_str()), (Some("assistant"), Some(PARTIAL)));
    assert!(answer.to_string().contains("application_shutdown"), "{answer}");
}

/// mcp.ts:947: a finished turn lets go of a remote connector that keeps its event stream open, and
/// such a connector does not hold up the server's stop
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_connector_goes_with_its_turn_and_holds_up_no_stop() {
    let connector = HttpMcp::start(Mcp::KeepsItsStreamOpen);
    let mut working = Working::on(|_| Answer::Whole(connector.clone())).await;
    working.until_the_phone_reads("All of it").await;
    working.until("the connector's stream closes", || connector.open_streams() == 0).await;
    let stopped = Instant::now();
    working.server.send_sigterm();
    let status = working.server.wait_exit().await;
    assert!(status.success(), "{status}: {}", working.server.stderr());
    assert!(stopped.elapsed() < Duration::from_secs(6), "it took {:?}", stopped.elapsed());
    assert!(!working.server.stderr().contains("Stopping"), "{}", working.server.stderr());
}

/// serve.ts `finally`: a command that ignores the stop is killed before the server is gone
#[tokio::test(flavor = "multi_thread")]
async fn stopping_ends_the_command_an_answer_runs() {
    let mut working = Working::on(|_| Answer::Run(stubborn_command())).await;
    working.until("the command starts", || working.project_file("pid").is_some()).await;
    let command = working.project_file("pid").unwrap().trim().parse().unwrap();
    working.server.send_sigterm();
    let status = working.server.wait_exit().await;
    assert!(status.success(), "{status}: {}", working.server.stderr());
    assert!(!is_process_running(command));
}

/// serve-command.ts:252-262: a second signal ends a stop that is still waiting, with 130, and here
/// takes the running command along
#[tokio::test(flavor = "multi_thread")]
async fn a_second_signal_ends_the_server_at_once() {
    let mut working = Working::on(|_| Answer::Run(stubborn_command())).await;
    working.until("the command starts", || working.project_file("pid").is_some()).await;
    let command = working.project_file("pid").unwrap().trim().parse().unwrap();
    working.server.send_sigterm();
    // It now has a second before it is killed, and the server waits for that.
    working.until("the command is asked to end", || working.project_file("asked").is_some()).await;
    working.server.send_sigterm();
    let status = working.server.wait_exit().await;
    assert_eq!(status.code(), Some(130), "{}", working.server.stderr());
    working.until("the command ends with it", || !is_process_running(command)).await;
}

/// rust-only: a killed server cannot remove the files with the whole output of long commands, so the
/// next one does; a stopped one leaves none (main forgets them, bounded-shell-command.ts)
#[tokio::test(flavor = "multi_thread")]
async fn the_next_server_removes_the_command_output_a_killed_one_left() {
    let long = "seq 1 9000; echo TAIL";
    let mut working = Working::on(|_| Answer::RunThenHalf(long.to_owned())).await;
    working.until_the_phone_reads(PARTIAL).await;
    let saved = working.saved_outputs();
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(fs::metadata(&saved[0]).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(fs::read_to_string(&saved[0]).unwrap().ends_with("\n9000\nTAIL"));

    working.server.child.kill().unwrap();
    working.server.child.wait().unwrap();
    assert_eq!(working.saved_outputs(), saved, "a killed server removes nothing");
    let serve = ["serve", "--no-pair", "--no-bonjour"];
    working.server = working.sandbox.start_foreground(&serve, None, "Aiden Remote listening").await;
    assert_eq!(working.saved_outputs(), Vec::<PathBuf>::new());

    let mut stopped = Working::on(|_| Answer::RunThenHalf(long.to_owned())).await;
    stopped.until_the_phone_reads(PARTIAL).await;
    assert_eq!(stopped.saved_outputs().len(), 1);
    stopped.server.send_sigterm();
    assert!(stopped.server.wait_exit().await.success(), "{}", stopped.server.stderr());
    assert_eq!(stopped.saved_outputs(), Vec::<PathBuf>::new());
}

/// Notes its own id, then ignores being asked to end for longer than a test takes.
fn stubborn_command() -> String {
    "trap 'echo yes > asked' TERM; echo $$ > pid; for i in $(seq 600); do sleep 0.05; done".to_owned()
}

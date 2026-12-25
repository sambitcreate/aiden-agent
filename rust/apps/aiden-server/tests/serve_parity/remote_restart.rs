//! rust-only: what a paired phone keeps across a restart of `aiden serve`
//! (`packages/cli/src/remote.ts:372-378`, `packages/cli/src/remote-chats.ts:140-157`): requests it
//! retries get the first answer, and the replies it missed are still there to read.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_remote_proto::Capability;
use aiden_server::daemon_turns::DaemonChats;
use aiden_server::serve_startup::{CliRemote, workspace_admin_command};
use serde_json::{Value, json};

use crate::serve_parity::support::{
    HttpsSseStream, LoopbackServer, https_remote_request, openai_sse_text, openai_sse_tool_call, temp_dir,
    write_models_json_for,
};

fn profile(base: &Path) -> (PathBuf, EnvSnapshot) {
    let (home, agent) = (base.join("home"), base.join("agent"));
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&agent).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    let vars = [("HOME", &home), ("AIDEN_CODING_AGENT_DIR", &agent)];
    let env = EnvSnapshot::from_pairs(vars.map(|(key, path)| (key.to_owned(), path.to_string_lossy().into_owned())));
    (agent, env)
}

/// One run of the server, as the phone reaches it.
struct Serving {
    daemon: Arc<DaemonChats>,
    remote: CliRemote,
    credential: String,
}

impl Serving {
    async fn start(agent: &Path, env: &EnvSnapshot, credential: &str) -> Self {
        let daemon = DaemonChats::with_env(agent, env.clone());
        let remote = CliRemote::start_standalone(agent, Arc::clone(&daemon), env).await.unwrap();
        Self { daemon, remote, credential: credential.to_owned() }
    }

    async fn send(&self, method: &str, path: &str, key: &str, body: Option<&Value>) -> (u16, Value, String) {
        let (port, ca) = (self.remote.port().await, self.remote.ca_cert_path());
        let headers = [("idempotency-key", key)];
        let headers = if key.is_empty() { &[][..] } else { &headers[..] };
        https_remote_request(port, &ca, path, method, Some(&self.credential), body, headers).await
    }

    async fn listed(&self, path: &str, key: &str) -> usize {
        let (status, listed, raw) = self.send("GET", path, "", None).await;
        assert_eq!(status, 200, "{raw}");
        listed[key].as_array().map_or(0, Vec::len)
    }

    async fn stop(self) {
        self.remote.stop().await;
        self.daemon.stop().await;
    }
}

#[tokio::test]
async fn a_phone_that_retries_after_serve_restarted_repeats_nothing_and_reads_the_reply_it_missed() {
    let base = temp_dir();
    let (agent, env) = profile(base.path());
    let folder = base.path().join("proj");
    fs::create_dir_all(&folder).unwrap();
    let add = ["add".into(), folder.to_string_lossy().into()];
    let workspace_id = workspace_admin_command(&agent, &add, &env).await.unwrap()["id"].as_str().unwrap().to_owned();
    let asked = Arc::new(AtomicUsize::new(0));
    let asks = Arc::clone(&asked);
    let model = LoopbackServer::start_sync(move |_, _, _, _| {
        asks.fetch_add(1, Ordering::SeqCst);
        (200, "text/event-stream".into(), openai_sse_text("Remote succeeded", "stop"))
    })
    .await;
    write_models_json_for(&agent, "cli-test", "openai-completions", &model.base_url(), "test");

    let mut serving = Serving::start(&agent, &env, "").await;
    let access = [
        Capability::ServerRead,
        Capability::WorkspaceRead,
        Capability::ChatRead,
        Capability::ChatWrite,
        Capability::BotRead,
        Capability::BotWrite,
        Capability::ScheduleRead,
        Capability::ScheduleWrite,
    ];
    let (device, credential) =
        serving.remote.issue_device("Test phone", Some(access.to_vec()), true, false).await.unwrap();
    serving.credential = credential.clone();
    let new_chat = json!({ "workspaceId": workspace_id, "providerId": "cli-test", "modelId": "test" });
    let (status, chat, raw) = serving.send("POST", "/chats", "create-chat-key-0001", Some(&new_chat)).await;
    assert_eq!(status, 201, "{raw}");
    let chat_id = chat["id"].as_str().unwrap().to_owned();
    let new_bot = json!({ "name": "Planner", "purpose": "Plan the week", "instructions": "Help me plan.",
        "avatar": { "version": 1, "shape": "orb", "color": "sky" } });
    let (status, bot, raw) = serving.send("POST", "/bots", "create-bot-key-00001", Some(&new_bot)).await;
    assert_eq!(status, 201, "{raw}");
    let new_task = json!({
        "name": "Morning summary", "schedule": "0 8 * * *", "timezone": "UTC", "mode": "llm",
        "permission": "read-only", "prompt": "Summarize yesterday", "workspaceId": workspace_id,
        "providerId": "cli-test", "modelId": "test", "confirmedForeground": true,
    });
    let (status, task, raw) = serving.send("POST", "/scheduled-tasks", "create-task-key-0001", Some(&new_task)).await;
    assert_eq!(status, 201, "{raw}");
    let turns = format!("/chats/{chat_id}/turns");
    let hello = json!({ "text": "Hello remote" });
    let (status, sent, raw) = serving.send("POST", &turns, "send-message-key-0001", Some(&hello)).await;
    assert_eq!(status, 202, "{raw}");
    serving.daemon.wait_for_chat_idle(&chat_id).await;
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    let (chats, bots) = (serving.listed("/chats", "chats").await, serving.listed("/bots", "bots").await);
    serving.stop().await;

    let serving = Serving::start(&agent, &env, &credential).await;
    let stream = format!("/streams/{}", sent["streamId"].as_str().unwrap());
    let (status, ended, raw) = serving.send("GET", &stream, "", None).await;
    assert_eq!((status, ended["state"].as_str()), (200, Some("done")), "{raw}");
    let (status, _, events) = serving.send("GET", &format!("{stream}/events"), "", None).await;
    assert!(status == 200 && events.contains("Remote succeeded"), "the missed reply is read again: {events}");

    let (_, again, raw) = serving.send("POST", &turns, "send-message-key-0001", Some(&hello)).await;
    assert_eq!(again["streamId"], sent["streamId"], "{raw}");
    let (_, again, raw) = serving.send("POST", "/chats", "create-chat-key-0001", Some(&new_chat)).await;
    assert_eq!(again["id"], chat["id"], "{raw}");
    let (_, again, raw) = serving.send("POST", "/bots", "create-bot-key-00001", Some(&new_bot)).await;
    assert_eq!(again["id"], bot["id"], "{raw}");
    let (_, again, raw) = serving.send("POST", "/scheduled-tasks", "create-task-key-0001", Some(&new_task)).await;
    assert_eq!(again["id"], task["id"], "{raw}");
    serving.daemon.wait_for_chat_idle(&chat_id).await;
    assert_eq!(asked.load(Ordering::SeqCst), 1, "the model was not asked twice");
    assert_eq!(serving.listed("/chats", "chats").await, chats);
    assert_eq!(serving.listed("/bots", "bots").await, bots);
    assert_eq!(serving.listed("/scheduled-tasks", "tasks").await, 1);

    // Both parts of the journal come back, and an unpaired phone's replies leave the disk.
    serving.remote.command(&["revoke".into(), device]).await.unwrap();
    serving.stop().await;
    for name in ["remote-streams.json", "remote-streams-live.json"] {
        let saved: Value = serde_json::from_slice(&fs::read(agent.join(name)).unwrap()).unwrap();
        assert_eq!(saved["streams"], json!([]), "{name}");
    }
}

/// Stopping the server ends a running reply before the phone's connections close and the streams are
/// saved (`packages/cli/src/remote.ts:883-893`): the phone hears that it was cancelled, and reads
/// the same after a restart instead of a reply that was cut off.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_still_running_when_serve_stops_is_saved_as_cancelled() {
    let base = temp_dir();
    let (agent, env) = profile(base.path());
    let folder = base.path().join("proj");
    fs::create_dir_all(&folder).unwrap();
    let add = ["add".into(), folder.to_string_lossy().into()];
    let workspace_id = workspace_admin_command(&agent, &add, &env).await.unwrap()["id"].as_str().unwrap().to_owned();
    workspace_admin_command(&agent, &["access".into(), workspace_id.clone(), "full".into()], &env).await.unwrap();
    // It ignores the polite signal, so ending it takes a second.
    let script = "trap '' TERM; echo yes > started; sleep 30; sleep 30";
    let command = json!({ "command": script, "description": "Waits for a minute" });
    let model = LoopbackServer::start_sync(move |_, _, _, asked| {
        let first = !asked.contains("\"tool_call_id\"");
        let answer = if first {
            openai_sse_tool_call("call-1", "run_command", &command)
        } else {
            openai_sse_text("It ended by itself.", "stop")
        };
        (200, "text/event-stream".into(), answer)
    })
    .await;
    write_models_json_for(&agent, "cli-test", "openai-completions", &model.base_url(), "test");

    let mut serving = Serving::start(&agent, &env, "").await;
    let access = [Capability::ServerRead, Capability::ChatRead, Capability::ChatWrite];
    let (_, credential) = serving.remote.issue_device("Test phone", Some(access.to_vec()), false, false).await.unwrap();
    serving.credential = credential.clone();
    let new_chat = json!({ "workspaceId": workspace_id, "providerId": "cli-test", "modelId": "test" });
    let (status, chat, raw) = serving.send("POST", "/chats", "create-chat-key-0001", Some(&new_chat)).await;
    assert_eq!(status, 201, "{raw}");
    let turns = format!("/chats/{}/turns", chat["id"].as_str().unwrap());
    let ask = json!({ "text": "Run it" });
    let (status, sent, raw) = serving.send("POST", &turns, "send-message-key-0001", Some(&ask)).await;
    assert_eq!(status, 202, "{raw}");
    let stream = format!("/streams/{}", sent["streamId"].as_str().unwrap());
    let (port, ca) = (serving.remote.port().await, serving.remote.ca_cert_path());
    let mut watching = HttpsSseStream::open(port, &ca, &format!("{stream}/events"), &credential).await.unwrap();
    let started = async {
        while !folder.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    if tokio::time::timeout(Duration::from_secs(20), started).await.is_err() {
        let (_, _, events) = serving.send("GET", &format!("{stream}/events"), "", None).await;
        panic!("the command starts: {events}");
    }

    serving.remote.stop().await;
    let mut heard = Vec::new();
    while heard.len() < 100
        && let Some(event) = watching.next_event(Duration::from_secs(5)).await
    {
        heard.push(event);
    }
    assert!(heard.last().is_some_and(|event| event.contains("\"type\":\"cancelled\"")), "{heard:?}");
    let saved: Value = serde_json::from_slice(&fs::read(agent.join("remote-streams.json")).unwrap()).unwrap();
    assert_eq!(saved["streams"][0]["state"], "cancelled", "saved before the server goes on stopping");
    serving.daemon.stop().await;

    let serving = Serving::start(&agent, &env, &credential).await;
    let (status, ended, raw) = serving.send("GET", &stream, "", None).await;
    assert_eq!((status, ended["state"].as_str()), (200, Some("cancelled")), "{raw}");
    serving.stop().await;
}

/// A ledger this build cannot read is never replaced by an empty one: Remote says so and does not
/// start, so nothing is carried out twice on a guess.
#[tokio::test]
async fn remote_does_not_start_over_a_request_ledger_it_cannot_read() {
    let base = temp_dir();
    let (agent, env) = profile(base.path());
    let ledger = agent.join("remote-operations.json");
    fs::write(&ledger, r#"{"version":2,"entries":"#).unwrap();
    let daemon = DaemonChats::with_env(&agent, env.clone());
    let started = CliRemote::start_standalone(&agent, Arc::clone(&daemon), &env).await;
    let error = started.err().expect("Remote does not start");
    assert!(error.contains("saved Remote requests"), "{error}");
    assert_eq!(fs::read_to_string(&ledger).unwrap(), r#"{"version":2,"entries":"#, "the file is kept");
    daemon.stop().await;
}

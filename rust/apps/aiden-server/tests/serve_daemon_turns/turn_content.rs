//! What a serve turn hands the model and keeps: the files of a message, whole tool results, and the
//! visuals of a reply that did not finish (`packages/cli/src/daemon-chats.ts`, `daemon-forks.ts`).

use std::path::{Path, PathBuf};

use aiden_chats::store::AppendMeta;
use aiden_core::EnvSnapshot;
use aiden_json::{Value, json};
use aiden_server::daemon_turns::{atomic_json, create_daemon_chat, shared_cli_mcp_manager};
use base64::Engine as _;

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, answer, assistant_messages, begin_turn, call_tool, call_tools,
    hang_after, reply,
};

/// A picture of one pixel.
const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

fn message_with_files() -> Value {
    json!({ "attachments": [
        { "id": "note", "name": "notes.txt", "kind": "text", "mimeType": "text/plain", "size": 10, "text": "NOTES_TEXT" },
        { "id": "shot", "name": "shot.png", "kind": "image", "mimeType": "image/png", "size": 70, "data": PIXEL },
    ] })
}

async fn turn(f: &DaemonFixture, chat: &str, opts: BeginTurnOpts) {
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, chat, opts).await.unwrap();
    f.daemon.wait_for_chat_idle(chat).await;
}

/// The content of the last message with `role` in one request, as text.
fn last_of(request: &Value, role: &str) -> String {
    let messages = request.get("messages").and_then(Value::as_array).unwrap();
    let message = messages.iter().rev().find(|m| m.get("role").and_then(Value::as_str) == Some(role)).unwrap();
    aiden_json::to_string(message.get("content").unwrap())
}

async fn seeing_model(hooks: Option<Value>) -> DaemonFixture {
    let model_patch = Some(json!({ "input": ["text", "image"] }));
    // Where a connector's program is found.
    let env = Some(EnvSnapshot::capture(["PATH", "HOME"]));
    DaemonFixture::new(FixtureOptions { model_patch, hooks, env, ..FixtureOptions::default() }).await
}

/// rust-only: #1231: the files of a message reach the model
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_files_of_a_message_reach_the_model() {
    let opts = || BeginTurnOpts { text: "Summarize.".to_owned(), stored: message_with_files(), ..Default::default() };
    let f = seeing_model(None).await;
    turn(&f, "files", opts()).await;
    let sent = last_of(&f.server.request_bodies()[0], "user");
    assert!(sent.contains(r"Summarize.\n\nAttachment: notes.txt\nNOTES_TEXT"), "{sent}");
    assert!(sent.contains(PIXEL), "{sent}");
    f.daemon.stop().await;

    let f = DaemonFixture::new(FixtureOptions::default()).await;
    turn(&f, "described", opts()).await;
    let sent = last_of(&f.server.request_bodies()[0], "user");
    assert!(sent.contains("(shot.png). Use inspect_image to analyze it."), "a text model hears of the image: {sent}");
    assert!(sent.contains("NOTES_TEXT") && !sent.contains(PIXEL), "{sent}");
    f.daemon.stop().await;
}

/// rust-only: #1202: a PDF goes to the model as a file or as its text, in its own turn and in later ones
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pdf_reaches_the_model_as_a_file_or_as_its_text() {
    let file = aiden_testkit::pdf::pdf(&["The plan"]);
    let data = base64::engine::general_purpose::STANDARD.encode(&file);
    let stored = json!({ "attachments": [{
        "id": "plan", "name": "plan.pdf", "kind": "document", "mimeType": "application/pdf",
        "size": file.len() as f64, "data": data,
    }] });
    for anthropic in [false, true] {
        let model_patch = Some(json!({ "input": ["text", "image", "pdf"] }));
        let f = DaemonFixture::new(FixtureOptions { anthropic, model_patch, ..FixtureOptions::default() }).await;
        let first = BeginTurnOpts { text: "Read it.".to_owned(), stored: stored.clone(), ..Default::default() };
        turn(&f, "plan", first).await;
        turn(&f, "plan", BeginTurnOpts { text: "And?".to_owned(), create: false, ..Default::default() }).await;
        let requests = f.server.request_bodies();
        for request in [requests.first().unwrap(), requests.last().unwrap()] {
            let sent = aiden_json::to_string(request);
            assert!(sent.contains("Read it."), "{sent}");
            let file = format!(r#""media_type":"application/pdf","data":"{data}""#);
            assert_eq!(sent.contains(&file), anthropic, "{sent}");
            let text = r"Attached PDF (extracted text): plan.pdf\n```\n--- Page 1 ---\nThe plan";
            assert_eq!(sent.contains(text), !anthropic, "{sent}");
        }
        assert!(aiden_json::to_string(requests.last().unwrap()).contains("And?"));
        f.daemon.stop().await;
    }
}

/// rust-only: #1231: a copied chat keeps the files of its earlier messages
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copied_chat_keeps_the_files_of_its_earlier_messages() {
    let f = seeing_model(None).await;
    create_daemon_chat(&f.daemon, "copied", "copied", &f.workspace.id, None).unwrap();
    let mut earlier = message_with_files().as_object().cloned().unwrap();
    earlier.insert("role", Value::from("user"));
    earlier.insert("content", Value::from("Read these."));
    for message in [Value::Object(earlier), json!({ "role": "assistant", "content": "Read." })] {
        f.daemon.chat_store.append_message("copied", &message, AppendMeta::default()).unwrap();
    }
    turn(&f, "copied", BeginTurnOpts { text: "And?".to_owned(), create: false, ..Default::default() }).await;
    let sent = aiden_json::to_string(&f.server.request_bodies()[0]);
    assert!(sent.contains(r"Attachment: notes.txt\nNOTES_TEXT") && sent.contains(PIXEL), "{sent}");
    f.daemon.stop().await;
}

/// rust-only: #1231: a tool's picture reaches the model, with what a hook adds as a part of its own
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tools_picture_reaches_the_model_beside_what_a_hook_adds() {
    let note = json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": "HOOK_NOTE" } });
    let command = format!("echo '{}'", aiden_json::to_string(&note));
    let hooks = json!({ "PostToolUse": [{ "hooks": [{ "type": "command", "command": command }] }] });
    let f = seeing_model(Some(hooks)).await;
    let script = f.dir.join("camera.mjs");
    let server = r"
import readline from 'node:readline';
const results = {
  initialize: { protocolVersion: '2024-11-05', capabilities: { tools: {} }, serverInfo: { name: 'camera', version: '1' } },
  'tools/list': { tools: [{ name: 'take', inputSchema: { type: 'object' } }] },
  'tools/call': { content: [{ type: 'text', text: 'SHOT_TEXT' }, { type: 'image', mimeType: 'image/png', data: 'PIXEL' }] },
};
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const { id, method } = JSON.parse(line);
  if (results[method]) console.log(JSON.stringify({ jsonrpc: '2.0', id, result: results[method] }));
});
";
    std::fs::write(&script, server.replace("PIXEL", PIXEL)).unwrap();
    let camera = json!({
        "id": "camera", "name": "Camera", "transport": "stdio", "command": "node", "args": [script.to_str().unwrap()],
        "enabled": true,
    });
    atomic_json(&f.dir.join("aiden-mcp.json"), &json!([camera])).unwrap();

    f.server.push_step(reply("Ready."));
    turn(&f, "camera", BeginTurnOpts::default()).await;
    let tools = f.server.request_bodies()[0].get("tools").and_then(Value::as_array).cloned().unwrap();
    let mut names = tools.iter().filter_map(|tool| tool.get("function")?.get("name")?.as_str());
    let take = names.rfind(|name| name.contains("take")).expect("the server's tool").to_owned();
    f.server.push_step(call_tool(&take, json!({})));
    let next = BeginTurnOpts { stream_id: Some("camera-2".to_owned()), create: false, ..Default::default() };
    turn(&f, "camera", next).await;
    let sent = aiden_json::to_string(&f.server.request_bodies()[2]);
    for part in ["SHOT_TEXT", "HOOK_NOTE", PIXEL] {
        assert!(sent.contains(part), "{part}: {sent}");
    }
    f.daemon.stop().await;
}

/// Two lists of servers that nobody has reconciled: the old `mcp.json` beside `aiden-mcp.json`. The
/// server of the new one writes the returned file when it is started.
pub fn unreconciled_servers(agent_dir: &Path) -> PathBuf {
    let started = agent_dir.join("server-started");
    let command = format!(": > '{}'", started.display());
    let server = |id: &str| {
        json!([{
            "id": id, "name": id, "enabled": true, "transport": "stdio", "command": "/bin/sh", "args": ["-c", command.as_str()],
        }])
    };
    atomic_json(&agent_dir.join("mcp.json"), &server("old")).unwrap();
    atomic_json(&agent_dir.join("aiden-mcp.json"), &server("current")).unwrap();
    started
}

/// rust-only: with an old `mcp.json` that can't be moved over, neither a chat nor what scheduled runs
/// share starts a server; once the lists are reconciled the next turn does, without a restart
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_server_starts_while_two_lists_are_not_reconciled() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let started = unreconciled_servers(&f.dir);
    f.server.push_step(reply("One."));
    turn(&f, "lists", BeginTurnOpts::default()).await;
    let dir = f.dir.clone();
    let scheduled = move || shared_cli_mcp_manager(&dir, &EnvSnapshot::default()).turn_tools(None, None, false);
    let offered = tokio::task::spawn_blocking(scheduled).await.unwrap();
    assert!(offered.tools.is_empty() && offered.unavailable.is_empty());
    assert!(!started.exists(), "half of the servers were used");

    std::fs::remove_file(f.dir.join("mcp.json")).unwrap();
    f.server.push_step(reply("Two."));
    let next = BeginTurnOpts { stream_id: Some("lists-2".to_owned()), create: false, ..Default::default() };
    turn(&f, "lists", next).await;
    assert!(started.exists());
    f.daemon.stop().await;
}

/// rust-only: #1231: a call whose reply was cut off is not run
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_from_a_cut_off_reply_is_not_run() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let arguments = r#"{"path":"cut.txt","content":"half"}"#;
    let call = json!({ "index": 0, "id": "call_1", "type": "function", "function": { "name": "write_file", "arguments": arguments } });
    let usage = json!({ "prompt_tokens": 10, "completion_tokens": 4096, "total_tokens": 4106 });
    f.server.push_step(answer(json!({ "role": "assistant", "tool_calls": [call] }), "length", usage));
    turn(&f, "cut", BeginTurnOpts::default()).await;
    let told = last_of(&f.server.request_bodies()[1], "tool");
    assert!(told.contains("was not executed: the response hit the output token limit"), "{told}");
    assert!(!f.dir.join("cut.txt").exists());
    f.daemon.stop().await;
}

/// rust-only: #1231: a hook that ends the turn lets the other calls of its step finish
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_that_ends_the_turn_lets_its_step_finish() {
    for event in ["PreToolUse", "PostToolUse"] {
        let command = r#"grep -q call_1 && echo '{"continue":false,"stopReason":"Enough."}' || true"#;
        let hooks = json!({ event: [{ "hooks": [{ "type": "command", "command": command }] }] });
        let f = DaemonFixture::new(FixtureOptions { hooks: Some(hooks), ..FixtureOptions::default() }).await;
        let write = |path: &str| ("write_file".to_owned(), json!({ "path": path, "content": "x" }));
        f.server.push_step(call_tools(vec![write("first.txt"), write("second.txt")]));
        turn(&f, "ended", BeginTurnOpts::default()).await;
        assert!(f.dir.join("second.txt").exists(), "{event}");
        assert_eq!(f.server.request_count(), 1, "{event}: the model is not asked again");
        f.daemon.stop().await;
    }
}

/// rust-only: #1231: a stopped reply keeps the visuals it showed
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_reply_keeps_the_visuals_it_showed() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let markup = "<Card><Text>Hello</Text></Card>";
    f.server.push_step(call_tool("render_ui", json!({ "title": "Card", "markup": markup })));
    f.server.push_step(hang_after("Partial"));
    let started = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "drawn", BeginTurnOpts::default()).await.unwrap();
    let _ = started.owner.next("chat:delta").await;
    f.daemon.cancel_chat("drawn", "user_stop").await;
    f.daemon.wait_for_chat_idle("drawn").await;
    let [saved] = &assistant_messages(&f.daemon, "drawn")[..] else { panic!("one reply") };
    assert_eq!(saved.get("uiVisuals").and_then(Value::as_array).map(Vec::len), Some(1), "{saved:?}");
    f.daemon.stop().await;
}

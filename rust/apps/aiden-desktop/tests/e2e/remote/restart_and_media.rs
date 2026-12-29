//! rust-only: what a paired phone keeps across a restart of the desktop, and the chat media it
//! opens (the desktop wiring of `main/services/aiden-remote-service-main.ts:700-850`; the services'
//! own cases are ported in `crates/aiden-remote-server/tests/parity/aiden_remote_chats*.rs` and
//! `crates/aiden-remote-host/tests/parity/aiden_remote_durable_operation.rs`).
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use std::process::Command;

use aiden_browser::recordings::{BrowserRecordingMimeType, save_browser_recording};
use aiden_chats::generative_ui_store::{ChatHtmlArtifact, StageHtmlInput};
use aiden_chats::store::AppendMeta;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value, json};
use aiden_limits::spending_core::SpendingOwner;

const API: &str = "/api/aiden/v1";
const RECORDING: &str = "recording-11111111-2222-4333-8444-555555555555";

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A paired phone: its port on this computer and its credential.
#[derive(Clone)]
pub(crate) struct Phone {
    port: u32,
    credential: String,
    pub(crate) device_id: String,
}

impl Phone {
    pub(crate) fn send(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> (u16, Vec<u8>) {
        let mut command = Command::new("curl");
        command.args(["-s", "-k", "--max-time", "30", "-X", method, "-w", "\n%{http_code}"]);
        command.args(["-H", "aiden-protocol-version: 1"]);
        if !self.credential.is_empty() {
            command.arg("-H").arg(format!("authorization: Bearer {}", self.credential));
        }
        for (name, value) in headers {
            command.arg("-H").arg(format!("{name}: {value}"));
        }
        if let Some(body) = body {
            command.args(["-H", "content-type: application/json", "--data-binary"]).arg(aiden_json::to_string(body));
        }
        command.arg(format!("https://127.0.0.1:{}{API}{path}", self.port));
        let output = command.output().expect("curl runs");
        assert!(output.status.success(), "curl {method} {path} failed: {}", String::from_utf8_lossy(&output.stderr));
        let end = output.stdout.iter().rposition(|byte| *byte == b'\n').expect("curl writes the status last");
        let status = String::from_utf8_lossy(&output.stdout[end + 1..]).trim().parse().expect("numeric status");
        (status, output.stdout[..end].to_vec())
    }

    pub(crate) fn get(&self, path: &str) -> (u16, Value) {
        let (status, body) = self.send("GET", path, &[], None);
        (status, aiden_json::parse_bytes(&body).unwrap_or(Value::Null))
    }

    pub(crate) fn post(&self, path: &str, key: &str, body: &Value) -> (u16, Value) {
        let (status, body) = self.send("POST", path, &[("idempotency-key", key)], Some(body));
        (status, aiden_json::parse_bytes(&body).unwrap_or(Value::Null))
    }

    pub(crate) fn listed(&self, path: &str, key: &str) -> Vec<Value> {
        let (status, listed) = self.get(path);
        assert_eq!(status, 200, "{path}: {listed:?}");
        listed.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
    }

    pub(crate) fn workspace(&self) -> String {
        text(&self.listed("/workspaces", "workspaces")[0], "id").to_owned()
    }

    pub(crate) fn create_chat(&self, key: &str) -> String {
        let (status, created) = self.post("/chats", key, &json!({ "workspaceId": self.workspace() }));
        assert_eq!(status, 201, "create chat: {created:?}");
        text(&created, "id").to_owned()
    }
}

pub(crate) fn launch_and_pair() -> (AppHarness, Phone) {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    let phone = pair(&mut app, "iphone", true);
    (app, phone)
}

/// Turns Remote Access on and pairs one more device through a real pairing window.
pub(crate) fn pair(app: &mut AppHarness, device_type: &str, accepts_bots: bool) -> Phone {
    let mut phone = Phone { port: 0, credential: String::new(), device_id: String::new() };
    let mut secret = String::new();
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        phone.port = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables").status.lan_port;
        let pairing =
            state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("a pairing window opens");
        let RemoteBeginPairingResult::Bootstrap(bootstrap) = pairing else {
            panic!("a loopback host always builds a bootstrap");
        };
        let payload = aiden_json::parse(&bootstrap.qr_payload).expect("the QR payload is JSON");
        secret = payload.get("bootstrap").map(|bootstrap| text(bootstrap, "secret").to_owned()).unwrap_or_default();
    });
    let mut exchange = json!({
        "secret": secret, "deviceName": "Test phone", "deviceType": device_type, "clientVersion": "1.0",
        "acceptsProgressCapabilities": true,
    });
    if accepts_bots {
        exchange.as_object_mut().expect("the exchange").insert("acceptsBotCapabilities", true.into());
    }
    let (status, body) = phone.send("POST", "/pairing/exchange", &[], Some(&exchange));
    let paired = aiden_json::parse_bytes(&body).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    phone.credential = text(&paired, "credential").to_owned();
    phone.device_id = text(&paired, "deviceId").to_owned();
    phone
}

/// The desktop serving again after a relaunch; the phone reaches it on its saved port.
pub(crate) fn serving_again(app: &mut AppHarness, phone: &mut Phone) {
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let status = state.services.remote.set_enabled(runtime, true).expect("Remote Access runs").status;
        assert!(status.running, "Remote Access runs again after a restart");
        phone.port = status.lan_port;
    });
}

fn message_count(app: &AppHarness, chat_id: &str) -> usize {
    let chat = app.state().services.chats.get(chat_id).expect("chat store reads").expect("the chat exists");
    chat.get("messages").and_then(Value::as_array).map_or(0, Vec::len)
}

/// Requests a phone retries after the desktop restarted get the first answer, whichever service
/// they went to, and the reply they missed is still there to read.
#[test]
fn a_phone_that_retries_after_a_restart_repeats_nothing_and_reads_the_reply_it_missed() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, mut phone) = launch_and_pair();
    let workspace = json!({ "mode": "folderless", "name": "Phone Project" });
    let (status, workspace_made) = phone.post("/workspaces", "workspace-key-0000001", &workspace);
    assert_eq!(status, 201, "{workspace_made:?}");
    let new_chat = json!({ "workspaceId": phone.workspace() });
    let (status, chat) = phone.post("/chats", "chat-create-key-0000001", &new_chat);
    assert_eq!(status, 201, "{chat:?}");
    let chat_id = text(&chat, "id").to_owned();
    let schedule = json!({
        "name": "Morning summary", "schedule": "0 8 * * *", "timezone": "UTC", "mode": "llm",
        "permission": "read-only", "prompt": "Summarize yesterday", "workspaceId": phone.workspace(),
        "confirmedForeground": true,
    });
    let (status, task) = phone.post("/scheduled-tasks", "schedule-key-0000001", &schedule);
    assert_eq!(status, 201, "{task:?}");
    let turns = format!("/chats/{chat_id}/turns");
    let hello = json!({ "text": "Hello from the phone" });
    let (status, sent) = phone.post(&turns, "turn-start-key-0000001", &hello);
    assert_eq!(status, 202, "{sent:?}");
    let stream = format!("/streams/{}", text(&sent, "streamId"));
    app.wait_until("the phone's reply ends", |_| text(&phone.get(&stream).1, "state") == "done");
    app.wait_until("the reply is saved", |app| message_count(app, &chat_id) == 2);
    let (chats, workspaces) = (phone.listed("/chats", "chats").len(), phone.listed("/workspaces", "workspaces").len());

    let mut app = app.relaunch();
    serving_again(&mut app, &mut phone);

    // The stream is read before anything writes the journal again: it came from the disk.
    let (status, ended) = phone.get(&stream);
    assert_eq!((status, text(&ended, "state")), (200, "done"), "{ended:?}");
    let (status, events) = phone.send("GET", &format!("{stream}/events"), &[("accept", "text/event-stream")], None);
    let events = String::from_utf8_lossy(&events).into_owned();
    assert!(status == 200 && events.contains("\"type\":\"done\""), "the missed reply is read again: {events}");

    let (_, again) = phone.post(&turns, "turn-start-key-0000001", &hello);
    assert_eq!(text(&again, "streamId"), text(&sent, "streamId"), "the same send: {again:?}");
    assert_eq!(message_count(&app, &chat_id), 2, "nothing was sent twice");
    let (_, again) = phone.post("/chats", "chat-create-key-0000001", &new_chat);
    assert_eq!(text(&again, "id"), chat_id, "the same chat: {again:?}");
    let (_, again) = phone.post("/workspaces", "workspace-key-0000001", &workspace);
    assert_eq!(text(&again, "id"), text(&workspace_made, "id"), "the same workspace: {again:?}");
    let (_, again) = phone.post("/scheduled-tasks", "schedule-key-0000001", &schedule);
    assert_eq!(text(&again, "id"), text(&task, "id"), "the same scheduled task: {again:?}");
    assert_eq!(phone.listed("/chats", "chats").len(), chats);
    assert_eq!(phone.listed("/workspaces", "workspaces").len(), workspaces);
    assert_eq!(phone.listed("/scheduled-tasks", "tasks").len(), 1);

    // A key spent on one request is refused for another, as it was before the restart.
    let (status, refused) = phone.post(&turns, "turn-start-key-0000001", &json!({ "text": "Something else" }));
    assert_eq!(status, 409, "{refused:?}");
    assert_eq!(message_count(&app, &chat_id), 2);
}

/// A reply the desktop was still writing when it went away reads as interrupted, not as unknown,
/// and an unpaired phone's streams leave the disk.
#[test]
fn a_reply_cut_off_by_a_crash_reads_as_ended_and_an_unpaired_phones_streams_are_dropped() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, mut phone) = launch_and_pair();
    let chat_id = phone.create_chat("chat-create-key-0000002");
    let mut arguments = Object::new();
    let options = json!([{ "label": "JSON", "description": "Data." }, { "label": "YAML", "description": "Text." }]);
    arguments.insert("questions", json!([{ "question": "Which format?", "header": "Format", "options": options }]));
    let _scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Ask me about the format".to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments }],
            final_text: "Never sent.".to_owned(),
        })
        .expect("enqueue the question");
    let ask = json!({ "text": "Ask me about the format" });
    let (status, sent) = phone.post(&format!("/chats/{chat_id}/turns"), "turn-start-key-0000002", &ask);
    assert_eq!(status, 202, "{sent:?}");
    let stream = format!("/streams/{}", text(&sent, "streamId"));
    app.wait_until("the phone's question", |_| {
        phone.get(&format!("{stream}/question")).1.get("question").is_some_and(|question| !question.is_null())
    });
    let live = app.paths().user_data.join("aiden-remote-streams-v1-live.json");
    app.wait_until("the running stream is on disk", |_| {
        std::fs::read_to_string(&live).is_ok_and(|saved| saved.contains("question_required"))
    });
    let at_crash = std::fs::read(&live).expect("the live journal");

    let mut app = app.relaunch_after_crash(|_| std::fs::write(&live, at_crash).expect("the journal the crash left"));
    serving_again(&mut app, &mut phone);
    let (status, ended) = phone.get(&stream);
    assert_eq!((status, text(&ended, "state")), (200, "interrupted"), "a cut-off reply has ended: {ended:?}");

    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        state.services.remote.revoke_device(runtime, &phone.device_id).expect("the phone is unpaired");
    });
    for name in ["aiden-remote-streams-v1.json", "aiden-remote-streams-v1-live.json"] {
        let saved = std::fs::read(app.paths().user_data.join(name)).expect("the journal is there");
        let saved = aiden_json::parse_bytes(&saved).expect("the journal is JSON");
        assert_eq!(saved.get("streams"), Some(&json!([])), "nothing the phone read is kept in {name}");
    }
}

/// The record of handled requests was unreadable when the desktop started, so Remote Access did not
/// come on. Once the file is repaired and Remote Access is turned on, every service works again
/// without another relaunch, and still knows the requests from before.
#[test]
fn a_repaired_request_record_brings_every_phone_service_back_without_a_relaunch() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (app, mut phone) = launch_and_pair();
    let first = json!({ "mode": "folderless", "name": "Phone Project" });
    let (status, made) = phone.post("/workspaces", "workspace-key-0000003", &first);
    assert_eq!(status, 201, "{made:?}");
    let file = app.paths().user_data.join("aiden-remote-operations-v1.json");
    let mut recorded = Vec::new();
    let mut app = app.relaunch_after_crash(|_| {
        recorded = std::fs::read(&file).expect("the record");
        std::fs::write(&file, "{\"version\":1,").expect("an unreadable record");
    });
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        assert!(state.services.remote.set_enabled(runtime, true).is_err(), "nothing is served on a guess");
    });

    std::fs::write(&file, recorded).expect("the record is repaired");
    serving_again(&mut app, &mut phone);
    let (_, again) = phone.post("/workspaces", "workspace-key-0000003", &first);
    assert_eq!(text(&again, "id"), text(&made, "id"), "the same workspace: {again:?}");
    let second = json!({ "mode": "folderless", "name": "Another Project" });
    let (status, workspace) = phone.post("/workspaces", "workspace-key-0000004", &second);
    assert_eq!(status, 201, "{workspace:?}");
    let schedule = json!({
        "name": "Morning summary", "schedule": "0 8 * * *", "timezone": "UTC", "mode": "llm",
        "permission": "read-only", "prompt": "Summarize yesterday", "workspaceId": phone.workspace(),
        "confirmedForeground": true,
    });
    let (status, task) = phone.post("/scheduled-tasks", "schedule-key-0000004", &schedule);
    assert_eq!(status, 201, "{task:?}");
    let bot = json!({ "name": "Planner", "purpose": "Plan the week", "instructions": "Help me plan.",
        "avatar": { "version": 1, "shape": "orb", "color": "sky" } });
    let (status, bot) = phone.post("/bots", "create-bot-key-0000004", &bot);
    assert_eq!(status, 201, "{bot:?}");
}

/// `chat-visual-viewer-v1` and `chat-browser-recordings-v1`: a phone opens the visuals and plays
/// the browser recordings its chat names, and no other chat's.
#[test]
fn a_phone_opens_a_chats_visual_full_screen_and_plays_its_browser_recording() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (app, phone) = launch_and_pair();
    let (chat_id, other) = (phone.create_chat("chat-create-key-0000003"), phone.create_chat("chat-create-key-0000004"));
    let html = "<p>Weekly total: 42</p>";
    let pages = std::sync::Arc::clone(app.state().services.extensions.generative_ui_artifacts());
    let page = ChatHtmlArtifact {
        id: "art-1".to_owned(),
        title: "Weekly total".to_owned(),
        mime_type: "text/html".to_owned(),
        size: html.len() as u64,
        media_id: "media-1".to_owned(),
    };
    let named = page.to_value();
    pages
        .stage(StageHtmlInput { chat_id: &chat_id, generation_id: "gen-1", model: None, artifact: page, html })
        .expect("stage the page");
    pages.commit(&chat_id, &["media-1"]).expect("keep the page");
    let mut video = vec![0, 0, 0, 24];
    video.extend_from_slice(b"ftypisom0123456789");
    save_browser_recording(&app.paths().user_data, RECORDING, BrowserRecordingMimeType::Mp4, &video)
        .expect("save the recording");
    let step = |id: &str, order: u32, tool: &str| {
        json!({
            "id": format!("tool-{id}"), "order": order, "kind": "tool", "toolCallId": format!("call-{id}"), "toolName": tool,
            "label": "Work", "status": "completed", "startedAt": 1000, "updatedAt": 1500, "finishedAt": 1500,
            "contentOffset": 0,
        })
    };
    let mut recorded = step("2", 1, "browser_recording_stop");
    let recording = json!({ "id": RECORDING, "mimeType": "video/mp4", "durationMs": 4000, "sizeBytes": video.len() });
    recorded.as_object_mut().expect("a step").insert("recording", recording);
    let reply = json!({
        "id": "reply-1", "role": "assistant", "content": "Here are your numbers.", "createdAt": 2000,
        "timeline": {
            "version": 3, "generationId": "gen-1", "status": "completed", "startedAt": 1000, "finishedAt": 2000,
            "steps": [step("1", 0, "render_artifact"), recorded],
        },
        "htmlArtifacts": [named],
        "htmlArtifactPlacements": [{ "mediaId": "media-1", "toolCallId": "call-1", "layout": "wide" }],
    });
    app.state().services.chats.append_message(&chat_id, &reply, AppendMeta::default()).expect("save the reply");

    let (_, server) = phone.get("/server");
    let features = aiden_json::to_string(server.get("features").unwrap_or(&Value::Null));
    assert!(features.contains("chat-visual-viewer-v1"), "{features}");
    assert!(features.contains("chat-browser-recordings-v1"), "{features}");

    let document = format!("/chats/{chat_id}/visuals/media-1/document?scheme=dark&theme=aiden");
    let (status, page) = phone.send("GET", &document, &[], None);
    let page = String::from_utf8_lossy(&page).into_owned();
    assert_eq!(status, 200, "{page}");
    assert!(page.starts_with("<!doctype html>") || page.starts_with("<!DOCTYPE html>"), "a page of its own");
    assert!(page.contains("Weekly total: 42"), "the visual is in it");
    let (status, _) = phone.get(&format!("/chats/{other}/visuals/media-1/document?scheme=dark&theme=aiden"));
    assert_eq!(status, 404, "another chat does not name it");

    let (status, played) = phone.send("GET", &format!("/chats/{chat_id}/recordings/{RECORDING}"), &[], None);
    assert_eq!((status, played), (200, video));
    let (status, _) = phone.get(&format!("/chats/{other}/recordings/{RECORDING}"));
    assert_eq!(status, 404, "another chat does not name it");
}

/// `spendingRefusal`: a message over the chat's limit is refused before it is saved, and the same
/// request goes through once more is allowed.
#[test]
fn a_phones_message_over_the_spending_limit_is_refused_before_it_is_saved() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    let chat_id = phone.create_chat("chat-create-key-0000005");
    let limit = |app: &AppHarness, usd: f64| {
        let mut patch = Object::new();
        patch.insert("spendingLimits", json!({ "chatUsd": usd }));
        app.state().services.stores.patch_settings(patch).expect("the limit is saved");
    };
    limit(&app, 0.01);
    app.state().services.limits.spending.record(&SpendingOwner::chat(&chat_id), 0.02).expect("recorded spend");
    let turns = format!("/chats/{chat_id}/turns");
    let message = json!({ "text": "One more thing" });
    let (status, refused) = phone.post(&turns, "turn-start-key-0000006", &message);
    assert_eq!(status, 409, "{refused:?}");
    let said = aiden_json::to_string(&refused);
    assert!(said.contains("operation_stale") && said.contains("$0.01 spending limit"), "{said}");
    assert_eq!(message_count(&app, &chat_id), 0, "a refused message is not in the chat");

    limit(&app, 5.0);
    let (status, sent) = phone.post(&turns, "turn-start-key-0000006", &message);
    assert_eq!(status, 202, "{sent:?}");
    app.wait_until("the reply is saved", |app| message_count(app, &chat_id) == 2);
}

//! rust-only: the conversation an earlier Rust `aiden serve` kept in `bot-service/sessions/<bot>.json`
//! goes into the Bot's `session.sqlite` once, and goes on there. The files here have the exact shape
//! that serve wrote.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bot_runtime::bot_input_entry::{BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND};
use aiden_bot_runtime::bot_proactive_tools::entry_brings_outside_content;
use aiden_bot_runtime::bot_session_service::{
    BOT_NOTICE_ENTRY_KIND, BotReplyOutcome, BotSessionService, BotSessionState,
};
use aiden_bot_runtime::durable_harness::{EntryRecord, TOOL_INTERRUPTED};
use aiden_bot_runtime::harness_host::{BOT_SESSION_FILE, bot_directory_name};
use aiden_bot_runtime::{ServeSessionImport, import_serve_session};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::bot_session_service::{Script, Setup, completed, input, reply, say};

const BOT: &str = "bot_1a2b3c4d5e6f";
/// Dumped from a session of the Electron app: one turn stopped inside a tool call, two messages behind it.
const PI_DURABLE: &str = include_str!("../../fixtures/electron-session-v3.sql");

fn person(id: &str, submission: &str, text: &str, at: i64) -> Value {
    json!({
        "id": id, "role": "user", "kind": BOT_PERSON_INPUT_KIND, "submissionId": submission,
        "content": text, "createdAt": at,
    })
}

fn asks_for(call: &str, name: &str, at: i64) -> Value {
    let arguments = json!({ "path": "notes.md" });
    json!({
        "id": "msg_call", "role": "assistant", "content": "Let me look.", "createdAt": at,
        "contentBlocks": [
            { "type": "thinking", "thinking": "hm", "thinkingSignature": "sig" },
            { "type": "text", "text": "Let me look." },
            { "type": "toolCall", "id": call, "name": name, "arguments": arguments },
        ],
        "thinkingBlocks": [{ "thinking": "hm", "thinkingSignature": "sig" }],
        "toolCalls": [{ "id": call, "name": name, "arguments": arguments }],
    })
}

fn result_of(call: &str, name: &str, said: &str, at: i64) -> Value {
    json!({
        "id": "msg_result", "role": "toolResult", "toolCallId": call, "toolName": name, "content": said,
        "isError": false, "createdAt": at,
    })
}

fn answer(text: &str, at: i64) -> Value {
    json!({
        "id": "msg_answer", "role": "assistant", "content": text, "createdAt": at,
        "contentBlocks": [{ "type": "text", "text": text }],
    })
}

/// A saved conversation with nothing running, plus `more`.
fn saved(entries: Vec<Value>, more: Value) -> Value {
    let mut doc = json!({
        "version": 1, "botId": BOT, "status": "idle", "runningSubmission": null, "interruptedSubmission": null,
        "entries": entries, "completedRequestIds": [],
    });
    for (key, value) in more.as_object().unwrap() {
        doc[key] = value.clone();
    }
    doc
}

fn session_file(profile: &Path) -> PathBuf {
    profile.join("bots").join(bot_directory_name(BOT).unwrap()).join(BOT_SESSION_FILE)
}

fn write_json(profile: &Path, doc: &Value) -> PathBuf {
    let folder = profile.join("bot-service").join("sessions");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join(format!("{BOT}.json"));
    std::fs::write(&file, serde_json::to_vec_pretty(doc).unwrap()).unwrap();
    file
}

fn import(profile: &Path, doc: &Value) -> Option<ServeSessionImport> {
    import_serve_session(&session_file(profile), &write_json(profile, doc)).unwrap()
}

fn open(profile: &Path, models: &Arc<Script>) -> BotSessionService {
    Setup::new(models).known([BOT]).open(profile)
}

async fn entries(service: &BotSessionService) -> Vec<EntryRecord> {
    let all = service.conversation(BOT).await.unwrap().all_entries().unwrap();
    all.into_iter().filter(|entry| entry.kind != "pi.system").collect()
}

fn said(entry: &EntryRecord) -> String {
    let content = &entry.model.first().map(|message| message["content"].clone()).unwrap_or_default();
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect(),
        _ => String::new(),
    }
}

/// rust-only: every kind of entry keeps its text, order, time, sender and blocks, and the file it came
/// from stays as it was
#[tokio::test]
async fn a_finished_conversation_comes_over_whole() {
    let profile = tempfile::tempdir().unwrap();
    let mut photo = person("msg_1", "sub_1", "What is in notes.md?", 1_000);
    photo["attachments"] = json!([{ "type": "image", "data": "aGk=", "mimeType": "image/jpeg", "name": "a.jpg" }]);
    let fire = json!({
        "id": "msg_9", "role": "user", "kind": BOT_ROUTINE_INPUT_KIND, "submissionId": "routine:r1:5",
        "requestId": "routine:r1:5", "content": "Check the news", "createdAt": 5_000,
        "data": { "label": "News", "routineOrigin": { "version": 1 } },
    });
    let notice = json!({ "id": "n", "kind": BOT_NOTICE_ENTRY_KIND, "createdAt": 4_999,
        "data": { "notice": "routine", "label": "News", "requestId": "routine:r1:5" } });
    let unmarked = json!({ "id": "old", "role": "user", "content": "from an old chat", "createdAt": 10 });
    let doc = saved(
        vec![
            unmarked,
            answer("Old answer", 20),
            photo,
            asks_for("call_1", "read_file", 1_100),
            result_of("call_1", "read_file", "milk", 1_200),
            answer("It says milk.", 1_300),
            notice,
            fire,
            answer("Nothing new.", 5_100),
        ],
        json!({ "completedRequestIds": ["routine:r1:5", "gone-1"] }),
    );
    let before = serde_json::to_vec_pretty(&doc).unwrap();
    let done = import(profile.path(), &doc).unwrap();
    assert_eq!(done, ServeSessionImport { entries: 9, queued: 0, interrupted: false });

    let service = open(profile.path(), &Script::new(vec![say("Hello again")]));
    let all = entries(&service).await;
    let kinds: Vec<&str> = all.iter().map(|entry| entry.kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "aiden.unmarked-input",
            "pi.assistant",
            BOT_PERSON_INPUT_KIND,
            "pi.assistant",
            "pi.tool-result",
            "pi.assistant",
            BOT_NOTICE_ENTRY_KIND,
            BOT_ROUTINE_INPUT_KIND,
            "pi.assistant",
        ]
    );
    assert_eq!(
        all.iter().map(said).collect::<Vec<_>>()[2..6],
        ["What is in notes.md?", "Let me look.", "milk", "It says milk."]
    );
    let times: Vec<i64> = all.iter().map(|entry| entry.created_at).collect();
    assert_eq!([times[0], times[2], times[4], times[8]], [10, 1_000, 1_200, 5_100]);
    assert_eq!(all[2].model[0]["content"][1], json!({ "type": "image", "data": "aGk=", "mimeType": "image/jpeg" }));
    assert_eq!(all[3].model[0]["content"][0]["thinkingSignature"], "sig");
    assert_eq!(all[3].model[0]["content"][2]["arguments"]["path"], "notes.md");
    assert_eq!(all[7].data.as_ref().unwrap()["label"], "News");
    // A message whose sender nobody recorded still counts as outside content; the person's does not.
    assert!(entry_brings_outside_content(&all[0]));
    assert!(!entry_brings_outside_content(&all[2]));

    // The same fire, or a message that was answered, is not run again.
    for request_id in ["routine:r1:5", "gone-1"] {
        assert!(service.submission_for_request(BOT, request_id).await.unwrap().is_some(), "{request_id}");
    }
    let id = service.submission_for_request(BOT, "routine:r1:5").await.unwrap().unwrap();
    assert_eq!(reply(&service, BOT, &id).await, completed("Nothing new."));

    let sent = service.send(BOT, input("Hi", "new-1")).await.unwrap();
    assert_eq!(reply(&service, BOT, &sent.submission_id).await, completed("Hello again"));
    let file = profile.path().join("bot-service/sessions").join(format!("{BOT}.json"));
    assert_eq!(std::fs::read(file).unwrap(), before);
}

/// rust-only: a second start imports nothing, even after the old file changed
#[tokio::test]
async fn it_happens_once() {
    let profile = tempfile::tempdir().unwrap();
    let first = saved(vec![person("a", "sub_1", "One", 1), answer("1", 2)], json!({}));
    assert!(import(profile.path(), &first).is_some());
    let second = saved(vec![person("a", "sub_1", "One", 1), answer("1", 2), person("b", "sub_2", "Two", 3)], json!({}));
    assert_eq!(import(profile.path(), &second), None);
    let service = open(profile.path(), &Script::new(vec![]));
    assert_eq!(entries(&service).await.iter().map(said).collect::<Vec<_>>(), ["One", "1"]);
}

/// rust-only: it stays done when the session was damaged and moved aside for an empty one. What waited
/// then was answered long ago, and must not run again
#[tokio::test]
async fn it_stays_done_after_the_session_was_lost() {
    let profile = tempfile::tempdir().unwrap();
    let left = json!({ "submissionId": "sub_7", "entryId": "msg_7", "requestId": "req-7", "text": "Pay the bill",
        "kind": BOT_PERSON_INPUT_KIND, "createdAt": 700 });
    let doc = saved(
        vec![person("a", "sub_1", "One", 1), answer("1", 2)],
        json!({ "status": "interrupted", "interruptedSubmission": "sub_7", "runningInput": left, "queued": [left] }),
    );
    assert!(import(profile.path(), &doc).unwrap().interrupted);
    let session = session_file(profile.path());
    let mark = session.with_file_name("session.sqlite.serve-import");
    // A crash before the mark beside the session was written: the next opening writes it.
    std::fs::remove_file(&mark).unwrap();
    assert_eq!(import(profile.path(), &doc), None);
    assert!(mark.exists());

    for side in ["-wal", "-shm"] {
        drop(std::fs::remove_file(session.with_file_name(format!("{BOT_SESSION_FILE}{side}"))));
    }
    std::fs::write(&session, "This is no database. ".repeat(500)).unwrap();
    let models = Script::new(vec![say("Hello")]);
    let service = open(profile.path(), &models);
    let report = service.initialize().await.unwrap();
    assert_eq!(report.interrupted_bots, Vec::<String>::new());
    service.shutdown().await.unwrap();
    drop(service);
    // What the server does before each opening.
    assert_eq!(import(profile.path(), &doc), None);
    let service = open(profile.path(), &models);
    assert_eq!(service.state(BOT).await.unwrap(), BotSessionState::Idle);
    assert_eq!((entries(&service).await.iter().filter(|e| said(e) == "Pay the bill").count(), models.calls()), (0, 0));
}

/// rust-only: a turn that failed is still one, with why, what it wrote and the choice to send it again,
/// although the list of endings has long dropped it
#[tokio::test]
async fn a_failed_reply_is_not_an_answer() {
    let profile = tempfile::tempdir().unwrap();
    let failed = |text: &str, at: i64| {
        json!({ "id": "msg_f", "role": "assistant", "content": text, "stopReason": "error",
            "errorMessage": "Overloaded", "createdAt": at })
    };
    let mut asked = person("a", "req-1", "Try", 1);
    asked["requestId"] = json!("req-1");
    let mut fire = person("b", "routine:r:1", "Digest", 3);
    fire["requestId"] = json!("routine:r:1");
    fire["kind"] = json!(BOT_ROUTINE_INPUT_KIND);
    import(profile.path(), &saved(vec![asked, failed("Let me", 2), fire, failed("", 4)], json!({}))).unwrap();

    let service = open(profile.path(), &Script::new(vec![say("Again")]));
    let all = entries(&service).await;
    let reply_of = &all[1].model[0];
    assert_eq!((said(&all[1]).as_str(), &reply_of["stopReason"]), ("Let me", &json!("error")));
    assert_eq!(reply_of["errorMessage"], "Overloaded");
    let fire = service.submission_for_request(BOT, "routine:r:1").await.unwrap().unwrap();
    let ended = reply(&service, BOT, &fire).await;
    assert!(matches!(&ended, BotReplyOutcome::Failed { detail: Some(why), .. } if why == "Overloaded"), "{ended:?}");
    // The person's own may be sent again, and the failed one is known as the one it replaces.
    assert_eq!(service.submission_for_request(BOT, "req-1").await.unwrap(), None);
    let sent = service.send(BOT, input("Try", "req-1")).await.unwrap();
    assert_eq!(reply(&service, BOT, &sent.submission_id).await, completed("Again"));
    let resent = service.conversation(BOT).await.unwrap().resent_entries().unwrap();
    assert_eq!(resent.into_iter().collect::<Vec<_>>(), [all[0].id]);
}

/// rust-only: what a Stop hook asked for goes on with the turn before it: the answer after it is that
/// message's, a failure after it is that message's too, and Resume goes on from it
#[tokio::test]
async fn a_stop_hooks_words_start_no_turn() {
    let hook = |at: i64| {
        json!({ "id": "msg_h", "role": "user", "kind": "pi.user", "content": "Check the pantry", "createdAt": at,
            "data": { "answerHook": true } })
    };
    let sent = |id: &str, text: &str, at: i64| {
        let mut sent = person(id, id, text, at);
        sent["requestId"] = json!(id);
        sent
    };
    let failed = json!({ "id": "msg_f", "role": "assistant", "content": "", "stopReason": "error",
        "errorMessage": "Overloaded", "createdAt": 8 });
    let entries = vec![
        sent("req-1", "Tea?", 1),
        answer("Noted", 2),
        hook(3),
        answer("The pantry is full", 4),
        sent("req-2", "Milk?", 5),
        answer("Noted too", 6),
        hook(7),
        failed,
    ];
    let running = json!({ "submissionId": "req-3", "entryId": "msg_3", "requestId": "req-3", "text": "Bread?",
        "kind": BOT_PERSON_INPUT_KIND, "createdAt": 9 });
    let doc = saved(
        entries,
        json!({ "status": "running", "runningSubmission": "req-3", "runningInput": running,
            "runningEntries": [answer("Noted as well", 10), hook(11)] }),
    );
    let profile = tempfile::tempdir().unwrap();
    let done = import(profile.path(), &doc).unwrap();
    assert_eq!(done, ServeSessionImport { entries: 11, queued: 0, interrupted: true });

    let models = Script::new(vec![say("No bread left")]);
    let service = open(profile.path(), &models);
    service.initialize().await.unwrap();
    let id = service.submission_for_request(BOT, "req-1").await.unwrap().unwrap();
    assert_eq!(reply(&service, BOT, &id).await, completed("The pantry is full"));
    assert_eq!(service.submission_for_request(BOT, "req-2").await.unwrap(), None, "it may be sent again");
    service.resume(BOT).await.unwrap();
    let id = service.submission_for_request(BOT, "req-3").await.unwrap().unwrap();
    assert_eq!(reply(&service, BOT, &id).await, completed("No bread left"));
    assert_eq!(models.calls(), 1);
    let texts: Vec<String> = self::entries(&service).await.iter().map(said).collect();
    assert_eq!(texts[8..], ["Bread?", "Noted as well", "Check the pantry", "No bread left"]);
}

/// rust-only: a turn cut off after its answer was saved only has to end: Resume asks no model again
#[tokio::test]
async fn a_turn_that_was_answered_is_not_answered_again() {
    let profile = tempfile::tempdir().unwrap();
    let running = json!({ "submissionId": "req-7", "entryId": "msg_7", "requestId": "req-7", "text": "Clean up",
        "kind": BOT_PERSON_INPUT_KIND, "createdAt": 700 });
    let doc = saved(
        vec![],
        json!({ "status": "running", "runningSubmission": "req-7", "runningInput": running,
            "runningEntries": [
                asks_for("call_1", "read_file", 710),
                result_of("call_1", "read_file", "milk", 720),
                answer("All clean", 730),
                { "id": "n", "kind": BOT_NOTICE_ENTRY_KIND, "createdAt": 731, "data": {} },
            ] }),
    );
    assert!(import(profile.path(), &doc).unwrap().interrupted);
    let models = Script::new(vec![say("A second answer")]);
    let service = open(profile.path(), &models);
    service.initialize().await.unwrap();
    service.resume(BOT).await.unwrap();
    let id = service.submission_for_request(BOT, "req-7").await.unwrap().unwrap();
    assert_eq!(reply(&service, BOT, &id).await, completed("All clean"));
    assert_eq!(models.calls(), 0);
}

/// rust-only: a conversation the desktop or the npm CLI already has goes first and stays whole
#[tokio::test]
async fn it_follows_what_the_other_app_already_has() {
    let profile = tempfile::tempdir().unwrap();
    let service = open(profile.path(), &Script::new(vec![say("From the desktop")]));
    let sent = service.send(BOT, input("Desktop", "shared-1")).await.unwrap();
    assert_eq!(reply(&service, BOT, &sent.submission_id).await, completed("From the desktop"));
    service.shutdown().await.unwrap();
    drop(service);

    let mut same = person("a", "shared-1", "Desktop too", 1);
    same["requestId"] = json!("shared-1");
    assert!(import(profile.path(), &saved(vec![same, answer("serve", 2)], json!({}))).is_some());
    let service = open(profile.path(), &Script::new(vec![]));
    let texts: Vec<String> = entries(&service).await.iter().map(said).collect();
    assert_eq!(texts, ["Desktop", "From the desktop", "Desktop too", "serve"]);
    let id = service.submission_for_request(BOT, "shared-1").await.unwrap().unwrap();
    assert_eq!(id, sent.submission_id);
}

/// rust-only: a turn that was cut off waits for Resume, keeps the steps it finished, and never runs a
/// tool again that may have had its effect
#[tokio::test]
async fn a_cut_off_turn_goes_on_with_resume() {
    let profile = tempfile::tempdir().unwrap();
    let running = json!({
        "submissionId": "req-7", "entryId": "msg_7", "requestId": "req-7", "text": "Clean up", "chainDepth": 0,
        "kind": BOT_PERSON_INPUT_KIND, "createdAt": 700,
    });
    let doc = saved(
        vec![person("a", "sub_1", "One", 1), answer("1", 2)],
        json!({
            "status": "running", "runningSubmission": "req-7", "runningInput": running,
            "runningEntries": [
                asks_for("call_1", "read_file", 710),
                result_of("call_1", "read_file", "milk", 720),
                asks_for("call_2", "delete_file", 730),
            ],
        }),
    );
    let done = import(profile.path(), &doc).unwrap();
    assert_eq!(done, ServeSessionImport { entries: 7, queued: 0, interrupted: true });

    let models = Script::new(vec![say("All clean")]);
    let service = open(profile.path(), &models);
    let report = service.initialize().await.unwrap();
    assert_eq!(report.interrupted_bots, [BOT]);
    let BotSessionState::Interrupted { submission_id } = service.state(BOT).await.unwrap() else {
        panic!("not interrupted")
    };
    assert_eq!(service.submission_for_request(BOT, "req-7").await.unwrap().as_deref(), Some(submission_id.as_str()));
    assert_eq!(models.calls(), 0);

    service.resume(BOT).await.unwrap();
    assert_eq!(reply(&service, BOT, &submission_id).await, completed("All clean"));
    let all = entries(&service).await;
    let texts: Vec<String> = all.iter().map(said).collect();
    let expected = ["One", "1", "Clean up", "Let me look.", "milk", "Let me look.", TOOL_INTERRUPTED, "All clean"];
    assert_eq!(texts, expected);
    assert_eq!(all[2].created_at, 700);
    assert_eq!(all[6].model[0]["isError"], true);
}

/// rust-only: a person's message drops the turn that waits, as it does for any other
#[tokio::test]
async fn a_cut_off_turn_can_be_dismissed() {
    let profile = tempfile::tempdir().unwrap();
    let running = json!({ "submissionId": "sub_7", "entryId": "msg_7", "text": "Clean up",
        "kind": BOT_PERSON_INPUT_KIND, "createdAt": 700 });
    let doc = saved(
        vec![],
        json!({ "status": "interrupted", "interruptedSubmission": "sub_7", "runningInput": running,
            "runningEntries": [asks_for("call_2", "delete_file", 730)] }),
    );
    assert!(import(profile.path(), &doc).unwrap().interrupted);
    let service = open(profile.path(), &Script::new(vec![say("Fine")]));
    let sent = service.send(BOT, input("Never mind", "new-1")).await.unwrap();
    assert_eq!(reply(&service, BOT, &sent.submission_id).await, completed("Fine"));
}

/// rust-only: a session the real Pi Durable wrote and left inside a tool call is not touched. The old
/// conversation comes over once that turn is finished, and every record of the other app stays as it was
#[tokio::test]
async fn an_open_turn_of_the_other_app_is_finished_first() {
    let profile = tempfile::tempdir().unwrap();
    let file = session_file(profile.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    rusqlite::Connection::open(&file).unwrap().execute_batch(PI_DURABLE).unwrap();
    let records = |table: &str| -> Vec<(i64, String)> {
        let conn = rusqlite::Connection::open(&file).unwrap();
        let mut all = conn.prepare(&format!("SELECT id, record FROM {table} ORDER BY id")).unwrap();
        all.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().map(Result::unwrap).collect()
    };
    let before = (records("entries"), records("submissions"));
    let doc = saved(vec![person("a", "old-1", "Old", 1), answer("Old answer", 2)], json!({}));
    assert_eq!(import(profile.path(), &doc), None);
    assert_eq!((records("entries"), records("submissions")), before);

    // Dismissed with the two messages behind it, so the session closes with nothing open.
    let service = open(profile.path(), &Script::new(vec![]));
    service.initialize().await.unwrap();
    service.dismiss(BOT).await.unwrap();
    for request_id in ["desk-3", "desk-4"] {
        let id = service.submission_for_request(BOT, request_id).await.unwrap().unwrap();
        assert_eq!(reply(&service, BOT, &id).await, BotReplyOutcome::Interrupted { settled: true }, "{request_id}");
    }
    service.shutdown().await.unwrap();
    drop(service);

    assert_eq!(import(profile.path(), &doc).unwrap().entries, 2);
    assert_eq!(records("entries")[..before.0.len()], before.0);
    let service = open(profile.path(), &Script::new(vec![]));
    let texts: Vec<String> = entries(&service).await.iter().map(said).collect();
    assert_eq!(texts.first().map(String::as_str), Some("hello"));
    assert_eq!(texts[texts.len() - 2..], ["Old", "Old answer"]);
}

/// rust-only: how a message without an answer ended decides whether it may be sent again
#[tokio::test]
async fn endings_keep_their_meaning() {
    let profile = tempfile::tempdir().unwrap();
    let mut tried = person("a", "req-1", "Try", 1);
    tried["requestId"] = json!("req-1");
    let mut stopped = person("b", "req-2", "Stop", 3);
    stopped["requestId"] = json!("req-2");
    let doc = saved(
        vec![tried, asks_for("c", "read_file", 2), result_of("c", "read_file", "x", 2), stopped],
        json!({ "endings": [
            { "submissionId": "req-1", "error": "Overloaded", "modelError": true },
            { "submissionId": "req-2" },
            { "submissionId": "req-3", "error": "Overloaded", "modelError": true },
            { "submissionId": "routine:r:1", "error": "Overloaded", "modelError": true },
        ] }),
    );
    import(profile.path(), &doc).unwrap();
    let service = open(profile.path(), &Script::new(vec![say("Again")]));
    let outcome = async |request_id: &str| match service.submission_for_request(BOT, request_id).await.unwrap() {
        Some(id) => Some(reply(&service, BOT, &id).await),
        None => None,
    };
    // Failed: may be sent again under its id. Stopped: ended for good. A fire runs once.
    assert_eq!(outcome("req-1").await, None);
    assert_eq!(outcome("req-3").await, None);
    assert_eq!(outcome("req-2").await, Some(BotReplyOutcome::Interrupted { settled: true }));
    let failed = BotReplyOutcome::Failed {
        error: "model_error".to_owned(),
        reason: Some("model_error".to_owned()),
        detail: Some("Overloaded".to_owned()),
    };
    assert_eq!(outcome("routine:r:1").await, Some(failed));
    let sent = service.send(BOT, input("Try", "req-1")).await.unwrap();
    assert!(!sent.deduped);
    assert_eq!(reply(&service, BOT, &sent.submission_id).await, completed("Again"));
}

/// rust-only: messages that waited keep their order, sender and id, and run once Resume lets them
#[tokio::test]
async fn waiting_messages_still_get_their_answer() {
    let profile = tempfile::tempdir().unwrap();
    let queued = |id: &str, text: &str, kind: &str| {
        json!({ "submissionId": id, "entryId": "m", "requestId": id, "text": text, "kind": kind, "createdAt": 5,
            "data": { "label": text } })
    };
    let doc = saved(
        vec![],
        json!({ "queued": [
            queued("q-1", "First", BOT_PERSON_INPUT_KIND),
            queued("routine:r:2", "Second", BOT_ROUTINE_INPUT_KIND),
        ] }),
    );
    let done = import(profile.path(), &doc).unwrap();
    assert_eq!(done, ServeSessionImport { entries: 0, queued: 2, interrupted: false });
    let service = open(profile.path(), &Script::new(vec![say("1"), say("2")]));
    service.initialize().await.unwrap();
    service.resume(BOT).await.unwrap();
    for (request_id, text) in [("q-1", "1"), ("routine:r:2", "2")] {
        let id = service.submission_for_request(BOT, request_id).await.unwrap().unwrap();
        assert_eq!(reply(&service, BOT, &id).await, completed(text));
    }
    let all = entries(&service).await;
    let kinds: Vec<&str> = all.iter().map(|entry| entry.kind.as_str()).filter(|kind| *kind != "pi.assistant").collect();
    assert_eq!(kinds, [BOT_PERSON_INPUT_KIND, BOT_ROUTINE_INPUT_KIND]);
}

/// rust-only: a file nobody can read changes nothing, so it can be brought over once it is repaired
#[tokio::test]
async fn a_damaged_file_leaves_the_session_alone() {
    let profile = tempfile::tempdir().unwrap();
    let good = saved(vec![person("a", "sub_1", "One", 1), answer("1", 2)], json!({}));
    let file = write_json(profile.path(), &good);
    std::fs::write(&file, b"{ \"version\": 1, \"entr").unwrap();
    let session = session_file(profile.path());
    assert!(import_serve_session(&session, &file).is_err());
    let mut newer = good.clone();
    newer["version"] = json!(2);
    std::fs::write(&file, newer.to_string()).unwrap();
    assert!(import_serve_session(&session, &file).is_err());
    let service = open(profile.path(), &Script::new(vec![]));
    assert_eq!(entries(&service).await.len(), 0);
    service.shutdown().await.unwrap();
    drop(service);
    assert!(import(profile.path(), &good).is_some());

    // No file at all: nothing is created.
    let other = tempfile::tempdir().unwrap();
    let absent = other.path().join("bot-service/sessions/x.json");
    assert_eq!(import_serve_session(&session_file(other.path()), &absent).unwrap(), None);
    assert!(!other.path().join("bots").exists());
}

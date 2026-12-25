//! port-of: main/services/aiden-remote-chats.test.ts
//!
//! Chat reads that answer `304` before the chat is projected (revision 74).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_remote_host::HostResult;
use aiden_remote_host::chats::chat_revision;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::chats::conditional::{ConditionalRead, ConditionalReader};
use aiden_remote_server::chats::{ChatBackend, ChatService, SummarySources};
use aiden_remote_server::http::Negotiation;

use crate::chats_fixture::{Fixture, FixtureOptions, fixture};

/// One stored chat the test edits in place (`app.mutateCurrent`).
#[derive(Default)]
struct EditableChat(Mutex<Object>);

impl EditableChat {
    fn edit(&self, change: impl FnOnce(&mut Object)) {
        change(&mut self.0.lock().unwrap());
    }

    fn messages(&self, change: impl FnOnce(&mut Vec<Value>)) {
        self.edit(|chat| change(chat.get_mut("messages").unwrap().as_array_mut().unwrap()));
    }

    fn message(&self, index: usize, key: &str, value: Value) {
        self.messages(|messages| {
            messages[index].as_object_mut().unwrap().insert(key, value);
        });
    }

    fn revision(&self) -> String {
        chat_revision(&self.0.lock().unwrap())
    }
}

struct Backend(Arc<EditableChat>);

impl ChatBackend for Backend {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        Ok(Vec::new())
    }
    fn list_all(&self) -> HostResult<Vec<Object>> {
        Ok(Vec::new())
    }
    fn list_regular(&self, _workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        Ok(Vec::new())
    }
    fn get(&self, _chat_id: &str) -> HostResult<Option<Object>> {
        Ok(Some(self.0.0.lock().unwrap().clone()))
    }
    fn create(&self, _workspace: &str, _provider: Option<&str>, _model: Option<&str>) -> HostResult<Object> {
        unreachable!("a conditional read never creates a chat")
    }
    fn append(&self, _chat: &str, _message: &Value, _provider: &str, _model: &str) -> HostResult<Object> {
        unreachable!("a conditional read never appends")
    }
}

fn reader(if_none_match: Option<&str>, app_controls: bool) -> ConditionalReader {
    let negotiation =
        Negotiation { get: true, if_none_match: if_none_match.map(str::to_owned), ..Negotiation::default() };
    ConditionalReader { negotiation, app_controls, app_proposals: false }
}

/// The last full and windowed reads of one chat, as an app-controls holder.
struct Reads {
    service: Arc<ChatService>,
    chat_id: String,
    chat: Arc<EditableChat>,
    full: String,
    window: String,
}

impl Reads {
    fn read(&self, full: Option<&str>, window: Option<&str>) -> (ConditionalRead, ConditionalRead) {
        (
            self.service.get_conditional(&self.chat_id, &reader(full, true)).unwrap(),
            self.service.messages_window_conditional(&self.chat_id, None, 3, &reader(window, true)).unwrap(),
        )
    }

    fn unchanged(&self) {
        let (full, window) = self.read(Some(&self.full), Some(&self.window));
        assert_eq!((full.value, full.etag.as_str()), (None, self.full.as_str()));
        assert_eq!((window.value, window.etag.as_str()), (None, self.window.as_str()));
    }

    /// Both validators miss after a change, carry the new revision, and then hit again.
    fn changed(&mut self) -> (Value, Value) {
        let (full, window) = self.read(Some(&self.full), Some(&self.window));
        assert_ne!(full.etag, self.full);
        assert_ne!(window.etag, self.window);
        let (full_value, window_value) = (full.value.unwrap(), window.value.unwrap());
        for value in [&full_value, &window_value] {
            assert_eq!(value.get("revision").and_then(Value::as_str), Some(self.chat.revision().as_str()));
        }
        (self.full, self.window) = (full.etag, window.etag);
        self.unchanged();
        (full_value, window_value)
    }
}

fn messages(value: &Value) -> &Vec<Value> {
    value.get("messages").and_then(Value::as_array).unwrap()
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn at<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(value, |value, key| value.get(key).unwrap_or(&Value::Null))
}

/// ts: pre-serialization conditional chat reads short-circuit 304 and track revision, query, and capability inputs
#[test]
fn conditional_chat_reads_answer_304_and_track_every_input() {
    let roles = ["user", "assistant"];
    let seeded: Vec<Value> = (0..5)
        .map(|index| {
            json!({
                "id": format!("message-{index}"),
                "role": roles[index % 2],
                "content": format!("Message {index}"),
                "createdAt": 2_000.0 + index as f64,
            })
        })
        .collect();
    let chat = Arc::new(EditableChat::default());
    let backend = Arc::clone(&chat);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let Fixture { service, store, chat_id, dir: _dir, .. } = runtime.block_on(async {
        fixture(FixtureOptions {
            messages: Value::Array(seeded),
            backend: Some(Box::new(move |_| Arc::new(Backend(backend)))),
            ..FixtureOptions::default()
        })
    });
    chat.edit(|chat| {
        *chat = ChatBackend::get(&*store, &chat_id).unwrap().unwrap();
        // The chat main's fixture edits in place has no store token (aiden-remote-chats.test.ts, `fixture`).
        chat.remove("summaryRevision");
    });
    let title_pending = Arc::new(AtomicBool::new(false));
    let pending = Arc::clone(&title_pending);
    let service = Arc::new(service.with_summary_sources(SummarySources {
        title_pending: Arc::new(move |_: &str| pending.load(Ordering::SeqCst)),
        active: Arc::new(HashSet::new),
        approvals: Arc::new(HashSet::new),
        inputs: Arc::new(HashSet::new),
        run_times: Arc::new(|_: &str| None),
        markers: None,
        triage: None,
    }));
    let window = |before: Option<&str>, limit: u32, known: Option<&str>, app_controls: bool| {
        service.messages_window_conditional(&chat_id, before, limit, &reader(known, app_controls))
    };

    let first = window(None, 3, None, false).unwrap();
    assert!(first.etag.starts_with("W/\"") && first.etag.ends_with('"'));
    assert_eq!(messages(first.value.as_ref().unwrap()).len(), 3);
    let hit = window(None, 3, Some(&first.etag), false).unwrap();
    assert_eq!(hit, ConditionalRead { etag: first.etag.clone(), value: None });

    for (limit, app_controls, titled) in [(4, false, false), (3, true, false), (3, false, true)] {
        title_pending.store(titled, Ordering::SeqCst);
        let other = window(None, limit, Some(&first.etag), app_controls).unwrap();
        assert_ne!(other.etag, first.etag);
        assert!(other.value.is_some(), "limit={limit} app_controls={app_controls} titlePending={titled}");
    }
    let paged = window(Some("message-4"), 2, None, false).unwrap();
    let ids: Vec<_> =
        messages(paged.value.as_ref().unwrap()).iter().filter_map(|m| text(m, "id").map(str::to_owned)).collect();
    assert_eq!(ids, ["message-2", "message-3"]);
    assert_ne!(paged.etag, first.etag);
    assert_eq!(window(Some("message-4"), 2, Some(&paged.etag), false).unwrap().value, None);
    let gone = |before: &str, known: &str| {
        let error = window(Some(before), 2, Some(known), false).unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::RevisionConflict));
        assert_eq!(error.as_service_error().status, 409);
    };
    gone("message-missing", "*");

    title_pending.store(false, Ordering::SeqCst);
    let mut reads = Reads {
        service: Arc::clone(&service),
        chat_id: chat_id.clone(),
        chat: Arc::clone(&chat),
        full: String::new(),
        window: String::new(),
    };
    reads.changed();

    chat.message(4, "content", "Message 4 (edited)".into());
    let (full, windowed) = reads.changed();
    assert_eq!(text(&messages(&full)[4], "text"), Some("Message 4 (edited)"));
    assert_eq!(text(messages(&windowed).last().unwrap(), "text"), Some("Message 4 (edited)"));

    for fallback in ["Appearance — This desktop.", "Appearance — Updated."] {
        let panel = json!({ "version": 1, "id": "panel-a", "topic": "appearance", "fallback": fallback });
        chat.message(3, "appPanels", json!([panel]));
        let (full, windowed) = reads.changed();
        for message in [&messages(&full)[3], &messages(&windowed)[1]] {
            let panels = message.get("appPanels").and_then(Value::as_array).unwrap();
            assert_eq!(panels.len(), 1);
            assert_eq!((text(&panels[0], "id"), text(&panels[0], "fallback")), (Some("panel-a"), Some(fallback)));
        }
    }

    chat.edit(|chat| {
        chat.insert("title", "Renamed conditional chat".into());
    });
    let (full, windowed) = reads.changed();
    assert_eq!(text(&full, "title"), Some("Renamed conditional chat"));
    assert_eq!(text(&windowed, "title"), Some("Renamed conditional chat"));

    title_pending.store(true, Ordering::SeqCst);
    let (full, windowed) = reads.changed();
    assert_eq!(full.get("titlePending"), Some(&Value::Bool(true)));
    assert_eq!(windowed.get("titlePending"), Some(&Value::Bool(true)));

    chat.messages(|messages| {
        messages.push(json!({ "id": "message-5", "role": "assistant", "content": "Message 5", "createdAt": 2_005.0 }));
    });
    let (full, windowed) = reads.changed();
    assert_eq!(messages(&full).len(), 6);
    assert_eq!(text(messages(&windowed).last().unwrap(), "id"), Some("message-5"));

    for summary in [
        json!({ "state": "pending", "afterMessageId": "message-0" }),
        json!({ "state": "ready", "afterMessageId": "message-0", "text": "Summary ready." }),
    ] {
        chat.edit(|chat| {
            let fork = json!({
                "chatId": "source-1",
                "messageId": "message-0",
                "position": "after",
                "at": 5_000.0,
                "summary": summary.clone(),
            });
            chat.insert("forkedFrom", fork);
        });
        let (full, windowed) = reads.changed();
        for value in [&full, &windowed] {
            assert_eq!(at(value, &["forkedFrom", "summary", "state"]), at(&summary, &["state"]));
            assert_eq!(at(value, &["forkedFrom", "summary", "text"]), at(&summary, &["text"]));
        }
    }

    chat.messages(|messages| messages.retain(|message| text(message, "id") != Some("message-4")));
    gone("message-4", &paged.etag);
    gone("message-4", "*");
}

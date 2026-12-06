//! port-of: main/services/aiden-remote-chats.test.ts
//!
//! Remote forks (`chat-fork-v1`, `chat-fork-summary-v1`): the chat service over a fork service
//! that copies the way the real one does (the `forkFixture` cases, over an in-memory chat like
//! the TS fixture's), and over the real chat store with the store-backed fork service.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::store::ChatStore;
use aiden_json::{Object, Value, json};
use aiden_remote_host::attachments::{AttachmentStore, AttachmentStoreOptions};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::dto::parse_chat_projection;
use aiden_remote_server::chats::{
    ChatBackend, ChatForks, ChatService, ForkCaller, ForkDeps, ForkErrorCode, ForkFailure, ForkRequest,
    ForkSummaryActions, ForkSummaryFailure, StoreForks, WorkspaceAdmission,
};

use crate::chats_fixture::{FixtureOptions, fixture};

const ONE_PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn object(value: Value) -> Object {
    value.as_object().cloned().unwrap()
}

/// The TS `chat(overrides)` helper.
fn chat(overrides: Value) -> Object {
    let mut base = object(json!({
        "id": "chat-1",
        "title": "New chat",
        "workspaceId": "workspace-1",
        "providerId": "provider-1",
        "model": "model-1",
        "createdAt": 1_000.0,
        "updatedAt": 2_000.0,
        "messages": [],
    }));
    for (key, value) in overrides.as_object().cloned().unwrap_or_default() {
        base.insert(key, value);
    }
    base
}

/// `forkSource()`: two settled turns; the second prompt carries an image.
fn fork_source() -> Object {
    chat(json!({"messages": [
        {"id": "u1", "role": "user", "content": "Why does it fail?", "createdAt": 1_100.0},
        {"id": "a1", "role": "assistant", "content": "A missing token.", "createdAt": 1_200.0},
        {"id": "u2", "role": "user", "content": "Fix it.", "createdAt": 1_300.0, "attachments": [
            {"id": "stored-image", "name": "screen.png", "mimeType": "image/png", "kind": "image", "size": 70.0,
             "data": ONE_PIXEL_PNG},
        ]},
        {"id": "a2", "role": "assistant", "content": "Fixed.", "createdAt": 1_400.0},
    ]}))
}

/// The TS fixture's in-memory `current` chat.
struct Memory {
    current: Mutex<Option<Object>>,
}

impl Memory {
    fn rows(&self, regular_only: bool) -> Vec<Object> {
        self.current
            .lock()
            .unwrap()
            .clone()
            .into_iter()
            .filter(|chat| !regular_only || !chat.contains_key("botId"))
            .collect()
    }
}

impl ChatBackend for Memory {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        Ok(self.rows(true))
    }
    fn list_all(&self) -> HostResult<Vec<Object>> {
        Ok(self.rows(false))
    }
    fn list_regular(&self, _workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        Ok(self.rows(true))
    }
    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        Ok(self.rows(false).into_iter().find(|chat| chat.get("id").and_then(Value::as_str) == Some(chat_id)))
    }
    fn create(&self, _workspace_id: &str, _provider_id: Option<&str>, _model: Option<&str>) -> HostResult<Object> {
        Err(HostError::msg("unused"))
    }
    fn append(&self, _chat_id: &str, _message: &Value, _provider_id: &str, _model: &str) -> HostResult<Object> {
        Err(HostError::msg("unused"))
    }
}

/// A fork service that copies the way the real one does: it checks the source with the caller,
/// then keeps the messages through (after) or up to (before) the cut under new ids.
struct CopyingForks {
    memory: Arc<Memory>,
    fail: Option<ForkFailure>,
    supports_summaries: bool,
    requests: Arc<Mutex<Vec<ForkRequest>>>,
}

impl ChatForks for CopyingForks {
    fn supports_summaries(&self) -> bool {
        self.supports_summaries
    }

    fn fork(&self, request: &ForkRequest, caller: &dyn ForkCaller) -> Result<Object, ForkFailure> {
        self.requests.lock().unwrap().push(request.clone());
        if let Some(fail) = &self.fail {
            return Err(fail.clone());
        }
        let Some(source) = self.memory.get(&request.chat_id)? else {
            return Err(ForkFailure::Fork(ForkErrorCode::NotFound, "The chat is no longer available.".to_owned()));
        };
        caller.assert_source(&source)?;
        let admission = caller.admit_workspace(source.get("workspaceId").and_then(Value::as_str).unwrap());
        (admission.release)();
        let messages = source.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(cut) = messages.iter().position(|m| m.get("id").and_then(Value::as_str) == Some(&request.message_id))
        else {
            return Err(ForkFailure::Fork(
                ForkErrorCode::MessageNotFound,
                "That message is no longer in this chat.".to_owned(),
            ));
        };
        let end = if request.position == "after" { cut + 1 } else { cut };
        let kept: Vec<Value> = messages[..end]
            .iter()
            .map(|message| {
                let mut copy = message.as_object().cloned().unwrap();
                let id = format!("f-{}", copy.get("id").and_then(Value::as_str).unwrap());
                copy.insert("id", id.into());
                Value::Object(copy)
            })
            .collect();
        let mut lineage = object(json!({
            "chatId": source.get("id").cloned().unwrap(),
            "messageId": request.message_id.as_str(),
            "position": request.position.as_str(),
            "at": 5_000.0,
        }));
        if let Some(summary) = &request.summary {
            let mut body = object(json!({
                "state": "pending",
                "afterMessageId": kept.last().and_then(|m| m.get("id")).cloned().unwrap(),
            }));
            if let Some(instructions) = summary {
                body.insert("instructions", instructions.as_str().into());
            }
            lineage.insert("summary", Value::Object(body));
        }
        let mut forked = source.clone();
        forked.insert("id", format!("fork-{}", self.requests.lock().unwrap().len()).into());
        forked.insert("messages", Value::Array(kept));
        forked.insert("forkedFrom", Value::Object(lineage));
        caller.assert_installable(&forked)?;
        Ok(forked)
    }
}

struct UnusedSummaries;

impl ForkSummaryActions for UnusedSummaries {
    fn retry(&self, _chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        Err(ForkSummaryFailure::Other(HostError::msg("unused")))
    }
    fn skip(&self, _chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        Err(ForkSummaryFailure::Other(HostError::msg("unused")))
    }
    fn cancel(&self, _chat_id: &str) -> bool {
        false
    }
}

#[derive(Default)]
struct ForkOptions {
    fail: Option<ForkFailure>,
    summaries: Option<Arc<dyn ForkSummaryActions>>,
    supports_summaries: Option<bool>,
    attachments: Option<AttachmentStore>,
    initial: Option<Object>,
}

struct ForkFixture {
    service: ChatService,
    requests: Arc<Mutex<Vec<ForkRequest>>>,
    admitted: Arc<Mutex<Vec<String>>>,
    _base: crate::chats_fixture::Fixture,
}

fn admit_into(admitted: Arc<Mutex<Vec<String>>>) -> Arc<dyn Fn(&str) -> WorkspaceAdmission + Send + Sync> {
    Arc::new(move |workspace_id: &str| {
        admitted.lock().unwrap().push(workspace_id.to_owned());
        WorkspaceAdmission { is_aborted: Box::new(|| false), release: Box::new(|| ()) }
    })
}

/// `forkFixture(options)`.
fn fork_fixture(options: ForkOptions) -> ForkFixture {
    let memory = Arc::new(Memory { current: Mutex::new(Some(options.initial.unwrap_or_else(fork_source))) });
    let requests = Arc::new(Mutex::new(Vec::new()));
    let admitted = Arc::new(Mutex::new(Vec::new()));
    let forks = ForkDeps {
        service: Arc::new(CopyingForks {
            memory: memory.clone(),
            fail: options.fail,
            supports_summaries: options.supports_summaries.unwrap_or(true),
            requests: requests.clone(),
        }),
        admit_workspace: admit_into(admitted.clone()),
        summaries: Some(options.summaries.unwrap_or_else(|| Arc::new(UnusedSummaries))),
    };
    let mut base = fixture(FixtureOptions {
        attachments: options.attachments,
        backend: Some(Box::new(move |_store| memory as Arc<dyn ChatBackend>)),
        forks: Some(Box::new(move |_store| forks)),
        ..FixtureOptions::default()
    });
    // The service moves out; the base keeps the temporary profile alive.
    let service = std::mem::replace(&mut base.service, fixture(FixtureOptions::default()).service);
    ForkFixture { service, requests, admitted, _base: base }
}

fn code_and_status(error: &HostError) -> (ErrorCode, u16) {
    let service = error.as_service_error();
    (service.code, service.status)
}

fn revision_of(service: &ChatService, chat_id: &str) -> String {
    service.get(chat_id).unwrap().get("revision").and_then(Value::as_str).unwrap().to_owned()
}

fn texts(chat: &Value) -> Vec<String> {
    chat.get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|m| m.get("text").and_then(Value::as_str).unwrap().to_owned())
        .collect()
}

/// `parseAidenRemoteChatForkResult(JSON.parse(JSON.stringify(forked)))` deep-equals `forked`: the
/// chat parses as a paired client parses it, and the prefill is exactly `{ text, attachments? }`
/// with each staged attachment's projection keys.
fn assert_fork_result_parses(forked: &Value) {
    let reparsed = aiden_json::parse(&aiden_json::to_string(forked)).unwrap();
    assert_eq!(&reparsed, forked);
    let record = forked.as_object().unwrap();
    assert!(record.keys().all(|key| key == "chat" || key == "prefill"), "{forked:?}");
    let chat = record.get("chat").unwrap();
    let parsed = parse_chat_projection(chat).unwrap();
    assert_eq!(&aiden_json::to_value(&parsed).unwrap(), chat);
    if let Some(prefill) = record.get("prefill").and_then(Value::as_object) {
        assert!(prefill.keys().all(|key| key == "text" || key == "attachments"));
        assert!(prefill.get("text").and_then(Value::as_str).is_some());
        for attachment in prefill.get("attachments").and_then(Value::as_array).into_iter().flatten() {
            let keys: Vec<&str> = attachment.as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(keys, ["id", "name", "mimeType", "kind", "size", "expiresAt"]);
            assert!(aiden_remote_host::attachments::is_attachment_id(
                attachment.get("id").and_then(Value::as_str).unwrap()
            ));
        }
    }
}

fn iso(ms: i64) -> String {
    aiden_remote_proto::time::iso_millis(ms).unwrap()
}

fn padded_ids(fill: char) -> Arc<dyn Fn() -> String + Send + Sync> {
    let sequence = Arc::new(AtomicU64::new(0));
    Arc::new(move || {
        let n = sequence.fetch_add(1, Ordering::SeqCst).to_string();
        format!("att_{}{n}", fill.to_string().repeat(43 - n.len()))
    })
}

/// ts: a Remote fork after a reply checks the revision, records lineage and replays by key
#[tokio::test]
async fn a_remote_fork_after_a_reply_checks_the_revision_records_lineage_and_replays_by_key() {
    let app = fork_fixture(ForkOptions::default());
    let revision = revision_of(&app.service, "chat-1");

    let stale = app
        .service
        .fork(
            "device-1",
            "chat-1",
            "rev_stale",
            "fork-key-000000000001",
            &json!({"messageId": "a1", "position": "after"}),
        )
        .await
        .unwrap_err();
    assert_eq!(code_and_status(&stale), (ErrorCode::RevisionConflict, 409));

    let key = "fork-key-000000000002";
    let input = json!({"messageId": "a1", "position": "after", "summary": {"focus": "  the parser  "}});
    let forked = app.service.fork("device-1", "chat-1", &revision, key, &input).await.unwrap();
    // The response is exactly what a paired client parses.
    assert_fork_result_parses(&forked);
    let chat = forked.get("chat").unwrap();
    assert_eq!(texts(chat), ["Why does it fail?", "A missing token."]);
    assert_eq!(
        chat.get("forkedFrom"),
        Some(&json!({
            "chatId": "chat-1",
            "messageId": "a1",
            "position": "after",
            "at": iso(5_000),
            "summary": {"state": "pending", "afterMessageId": "f-a1", "focus": "the parser"},
        }))
    );
    assert_eq!(forked.get("prefill"), None);
    assert_eq!(*app.admitted.lock().unwrap(), ["workspace-1"]);

    // A retry with the same key gets the same fork; nothing is copied twice.
    assert_eq!(app.service.fork("device-1", "chat-1", &revision, key, &input).await.unwrap(), forked);
    assert_eq!(app.requests.lock().unwrap().len(), 2);
}

/// ts: a Remote fork before a prompt returns it to edit with its attachments restaged
#[tokio::test]
async fn a_remote_fork_before_a_prompt_returns_it_to_edit_with_its_attachments_restaged() {
    let attachments = AttachmentStore::new(AttachmentStoreOptions {
        now: Some(Arc::new(|| 20_000)),
        random_id: Some(padded_ids('C')),
        ..AttachmentStoreOptions::default()
    });
    let app = fork_fixture(ForkOptions { attachments: Some(attachments.clone()), ..ForkOptions::default() });
    let revision = revision_of(&app.service, "chat-1");

    let forked = app
        .service
        .fork(
            "device-1",
            "chat-1",
            &revision,
            "fork-key-000000000003",
            &json!({"messageId": "u2", "position": "before"}),
        )
        .await
        .unwrap();
    let chat = forked.get("chat").unwrap();
    assert_eq!(texts(chat), ["Why does it fail?", "A missing token."]);
    let prefill = forked.get("prefill").unwrap();
    assert_eq!(prefill.get("text").and_then(Value::as_str), Some("Fix it."));
    let staged = prefill.get("attachments").and_then(Value::as_array).unwrap();
    assert_eq!(staged[0].get("name").and_then(Value::as_str), Some("screen.png"));
    assert_eq!(staged.len(), 1);
    assert_fork_result_parses(&forked);

    // The staged attachment sends with the next turn in the fork, for this device only.
    let fork_id = chat.get("id").and_then(Value::as_str).unwrap();
    let ids = json!([staged[0].get("id").cloned().unwrap()]);
    assert_eq!(
        attachments.consume("device-2", fork_id, Some(&ids)).unwrap_err().code(),
        Some(ErrorCode::HandleWrongDevice)
    );
    assert_eq!(
        attachments.consume("device-1", "chat-1", Some(&ids)).unwrap_err().code(),
        Some(ErrorCode::HandleInvalid)
    );
    let resent = attachments.consume("device-1", fork_id, Some(&ids)).unwrap().unwrap();
    assert_eq!(resent[0].get("data").and_then(Value::as_str), Some(ONE_PIXEL_PNG));

    // A fork after a reply keeps the prompt in history, so there is nothing to edit.
    let after = app
        .service
        .fork(
            "device-1",
            "chat-1",
            &revision,
            "fork-key-000000000004",
            &json!({"messageId": "a2", "position": "after"}),
        )
        .await
        .unwrap();
    assert_eq!(after.get("prefill"), None);
}

static FORK_KEYS: AtomicU64 = AtomicU64::new(0);

/// ts: Remote fork failures carry the status and code a client acts on
#[tokio::test]
async fn remote_fork_failures_carry_the_status_and_code_a_client_acts_on() {
    async fn run(fail: Option<ForkFailure>, input: Value, initial: Option<Object>) -> HostResult<Value> {
        let app = fork_fixture(ForkOptions { fail, initial, ..ForkOptions::default() });
        let revision = revision_of(&app.service, "chat-1");
        let key = format!("fork-key-{:012}", FORK_KEYS.fetch_add(1, Ordering::SeqCst) + 100);
        app.service.fork("device-1", "chat-1", &revision, &key, &input).await
    }
    let cut = || json!({"messageId": "a1", "position": "after"});
    let fork_error = |code, message: &str| Some(ForkFailure::Fork(code, message.to_owned()));

    let busy = run(fork_error(ForkErrorCode::Busy, "Busy."), cut(), None).await.unwrap_err();
    assert_eq!(code_and_status(&busy), (ErrorCode::OperationInProgress, 409));
    assert!(busy.as_service_error().retryable);
    let missing = run(None, json!({"messageId": "missing", "position": "after"}), None).await.unwrap_err();
    assert_eq!(code_and_status(&missing), (ErrorCode::NotFound, 404));
    let ineligible =
        run(fork_error(ForkErrorCode::Ineligible, "Pick a settled reply."), cut(), None).await.unwrap_err();
    assert_eq!(code_and_status(&ineligible), (ErrorCode::InvalidRequest, 400));
    let too_large = run(fork_error(ForkErrorCode::TooLarge, "Too large."), cut(), None).await.unwrap_err();
    assert_eq!(code_and_status(&too_large), (ErrorCode::PayloadTooLarge, 413));
    let unavailable = run(fork_error(ForkErrorCode::Unavailable, "Recovering."), cut(), None).await.unwrap_err();
    assert_eq!(code_and_status(&unavailable), (ErrorCode::OperationInProgress, 409));

    for malformed in [
        json!({"messageId": "a1"}),
        json!({"messageId": "a1", "position": "middle"}),
        json!({"messageId": "a1/../x", "position": "after"}),
        json!({"messageId": "a1", "position": "after", "extra": true}),
        json!({"messageId": "a1", "position": "after", "summary": {"focus": "   "}}),
        json!({"messageId": "a1", "position": "after", "summary": {"focus": "x".repeat(1_001)}}),
        // The desktop's internal name for the focus is not part of the wire.
        json!({"messageId": "a1", "position": "after", "summary": {"instructions": "parser"}}),
    ] {
        let error = run(None, malformed.clone(), None).await.unwrap_err();
        assert_eq!(code_and_status(&error), (ErrorCode::InvalidRequest, 400), "{malformed:?}");
    }

    // Bot chats are not forked from a paired device.
    let mut bot = fork_source();
    bot.insert("botId", "bot-1".into());
    let refused = run(None, cut(), Some(bot)).await.unwrap_err();
    assert_eq!(code_and_status(&refused), (ErrorCode::NotFound, 404));
}

/// ts: a host without summaries refuses Fork with summary but still forks
#[tokio::test]
async fn a_host_without_summaries_refuses_fork_with_summary_but_still_forks() {
    let app = fork_fixture(ForkOptions { supports_summaries: Some(false), ..ForkOptions::default() });
    assert!(app.service.supports_forks());
    assert!(!app.service.supports_fork_summaries());
    let revision = revision_of(&app.service, "chat-1");
    let refused = app
        .service
        .fork(
            "device-1",
            "chat-1",
            &revision,
            "fork-key-000000000005",
            &json!({"messageId": "a1", "position": "after", "summary": {}}),
        )
        .await
        .unwrap_err();
    assert_eq!(code_and_status(&refused), (ErrorCode::NotFound, 404));
    assert_eq!(app.requests.lock().unwrap().len(), 0);
    let plain = app
        .service
        .fork(
            "device-1",
            "chat-1",
            &revision,
            "fork-key-000000000006",
            &json!({"messageId": "a1", "position": "after"}),
        )
        .await
        .unwrap();
    let chat = plain.get("chat").unwrap();
    assert_eq!(chat.get("forkedFrom").and_then(|lineage| lineage.get("summary")), None);
    let plain_id = chat.get("id").and_then(Value::as_str).unwrap();
    assert_eq!(code_and_status(&app.service.cancel_fork_summary(plain_id).unwrap_err()), (ErrorCode::NotFound, 404));
}

/// The summary actions the TS case scripts, recording each call.
struct ScriptedSummaries {
    calls: Arc<Mutex<Vec<String>>>,
    pending: Object,
    storage_failure: HostError,
}

impl ForkSummaryActions for ScriptedSummaries {
    fn retry(&self, chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        let mut calls = self.calls.lock().unwrap();
        calls.push(format!("retry:{chat_id}"));
        Err(if calls.len() == 1 {
            ForkSummaryFailure::State("Only a failed summary can be retried.".to_owned())
        } else {
            ForkSummaryFailure::Other(self.storage_failure.clone())
        })
    }
    fn skip(&self, chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        self.calls.lock().unwrap().push(format!("skip:{chat_id}"));
        let mut skipped = self.pending.clone();
        let mut lineage = skipped.get("forkedFrom").and_then(Value::as_object).cloned().unwrap();
        lineage.remove("summary");
        skipped.insert("forkedFrom", Value::Object(lineage));
        Ok(skipped)
    }
    fn cancel(&self, chat_id: &str) -> bool {
        self.calls.lock().unwrap().push(format!("cancel:{chat_id}"));
        false
    }
}

struct AlwaysPending(Object);

impl ForkSummaryActions for AlwaysPending {
    fn retry(&self, _chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        Ok(self.0.clone())
    }
    fn skip(&self, _chat_id: &str) -> Result<Object, ForkSummaryFailure> {
        Ok(self.0.clone())
    }
    fn cancel(&self, _chat_id: &str) -> bool {
        true
    }
}

/// ts: fork summary actions reach only forks with a summary and report a moved-on summary as a conflict
#[tokio::test]
async fn fork_summary_actions_reach_only_forks_with_a_summary_and_report_a_moved_on_summary_as_a_conflict() {
    let mut pending = fork_source();
    pending.insert(
        "forkedFrom",
        json!({
            "chatId": "source-1", "messageId": "a1", "position": "after", "at": 5_000.0,
            "summary": {"state": "failed", "afterMessageId": "a2", "error": "Summary cancelled."},
        }),
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    let storage_failure = HostError::msg("EACCES: /Users/private/Library/Aiden/chats/chat-1.json");
    let app = fork_fixture(ForkOptions {
        initial: Some(pending.clone()),
        summaries: Some(Arc::new(ScriptedSummaries {
            calls: calls.clone(),
            pending: pending.clone(),
            storage_failure: storage_failure.clone(),
        })),
        ..ForkOptions::default()
    });
    assert!(app.service.supports_fork_summaries());

    let conflict = app.service.retry_fork_summary("chat-1").unwrap_err();
    assert_eq!(code_and_status(&conflict), (ErrorCode::RevisionConflict, 409));
    assert_eq!(conflict.to_string(), "Only a failed summary can be retried.");
    // Anything else is not a conflict, and its text is not handed to the device as one.
    assert_eq!(app.service.retry_fork_summary("chat-1").unwrap_err(), storage_failure);
    let skipped = app.service.skip_fork_summary("chat-1").unwrap();
    let lineage = skipped.get("forkedFrom").unwrap();
    assert_eq!(lineage.get("summary"), None);
    assert_eq!(lineage.get("chatId").and_then(Value::as_str), Some("source-1"));
    assert_eq!(app.service.cancel_fork_summary("chat-1").unwrap(), json!({"cancelled": false}));
    assert_eq!(*calls.lock().unwrap(), ["retry:chat-1", "retry:chat-1", "skip:chat-1", "cancel:chat-1"]);

    // A chat that is not a fork with a summary has no summary to act on.
    let plain =
        fork_fixture(ForkOptions { summaries: Some(Arc::new(AlwaysPending(pending))), ..ForkOptions::default() });
    assert_eq!(code_and_status(&plain.service.cancel_fork_summary("chat-1").unwrap_err()), (ErrorCode::NotFound, 404));
}

/// ts: a fork summary reaches a paired device without host files or provider errors
#[tokio::test]
async fn a_fork_summary_reaches_a_paired_device_without_host_files_or_provider_errors() {
    let lineage = |summary: Value| {
        let mut chat = fork_source();
        chat.insert(
            "forkedFrom",
            json!({"chatId": "source-1", "messageId": "a1", "position": "after", "at": 5_000.0, "summary": summary}),
        );
        chat
    };
    let files = json!({"read": ["/Users/private/project/secret.ts"], "modified": ["/Users/private/project/parser.ts"]});
    let read = |chat: Object| {
        let projected =
            fork_fixture(ForkOptions { initial: Some(chat), ..ForkOptions::default() }).service.get("chat-1").unwrap();
        // Every summary state parses the way a paired client parses it.
        let parsed = parse_chat_projection(&projected).unwrap();
        assert_eq!(aiden_json::to_value(&parsed).unwrap(), projected);
        projected.get("forkedFrom").and_then(|lineage| lineage.get("summary")).cloned()
    };

    assert_eq!(
        read(lineage(json!({
            "state": "failed",
            "afterMessageId": "a2",
            "instructions": "the parser",
            "files": files.clone(),
            "error": "401 Unauthorized from https://api.provider.example/v1 (key sk-live-123)",
        }))),
        Some(json!({
            "state": "failed", "afterMessageId": "a2", "focus": "the parser", "error": "The summary could not be generated.",
        }))
    );
    // Aiden's own failure text is safe to show as it is.
    assert_eq!(
        read(lineage(json!({"state": "failed", "afterMessageId": "a2", "error": "Summary cancelled."}))),
        Some(json!({"state": "failed", "afterMessageId": "a2", "error": "Summary cancelled."}))
    );
    assert_eq!(
        read(lineage(
            json!({"state": "ready", "afterMessageId": "a2", "text": "Settled on revision 21.", "files": files})
        )),
        Some(json!({"state": "ready", "afterMessageId": "a2", "text": "Settled on revision 21."}))
    );
}

/// The real chat store with the store-backed fork service and a no-op workspace admission.
fn store_forks(store: Arc<ChatStore>) -> ForkDeps {
    ForkDeps {
        service: Arc::new(StoreForks::new(store, Arc::new(|_: &str| true), Arc::new(|_: &str| true))),
        admit_workspace: admit_into(Arc::default()),
        summaries: None,
    }
}

/// ts: a Remote fork before a prompt restages its photo from the Mac's image file
#[tokio::test]
async fn a_remote_fork_before_a_prompt_restages_its_photo_from_the_macs_image_file() {
    let attachments = AttachmentStore::new(AttachmentStoreOptions {
        now: Some(Arc::new(|| 20_000)),
        random_id: Some(padded_ids('E')),
        ..AttachmentStoreOptions::default()
    });
    let app = fixture(FixtureOptions {
        messages: json!([
            {"role": "user", "content": "Why does it fail?"},
            {"role": "assistant", "content": "A missing token."},
            {"role": "user", "content": "Fix it.", "attachments": [
                {"id": "screen", "name": "screen.png", "mimeType": "image/png", "kind": "image", "size": 70.0,
                 "data": ONE_PIXEL_PNG},
            ]},
        ]),
        attachments: Some(attachments.clone()),
        forks: Some(Box::new(store_forks)),
        ..FixtureOptions::default()
    });
    let source = app.store.get(&app.chat_id).unwrap().unwrap();
    let stored_photo = &source.get("messages").and_then(Value::as_array).unwrap()[2];
    let cut = stored_photo.get("id").and_then(Value::as_str).unwrap().to_owned();
    let revision = revision_of(&app.service, &app.chat_id);
    let forked = app
        .service
        .fork(
            "device-1",
            &app.chat_id,
            &revision,
            "fork-key-000000000098",
            &json!({"messageId": cut, "position": "before"}),
        )
        .await
        .unwrap();
    let prefill = forked.get("prefill").unwrap();
    assert_eq!(prefill.get("text").and_then(Value::as_str), Some("Fix it."));
    let staged = prefill.get("attachments").and_then(Value::as_array).unwrap();
    let names: Vec<&str> = staged.iter().map(|a| a.get("name").and_then(Value::as_str).unwrap()).collect();
    assert_eq!(names, ["screen.png"]);
    let fork_id = forked.get("chat").and_then(|chat| chat.get("id")).and_then(Value::as_str).unwrap();
    let resent =
        attachments.consume("device-1", fork_id, Some(&json!([staged[0].get("id").cloned().unwrap()]))).unwrap();
    assert_eq!(resent.unwrap()[0].get("data").and_then(Value::as_str), Some(ONE_PIXEL_PNG));
}

/// ts: a fork too large to send from a paired device is refused without creating it
#[tokio::test]
async fn a_fork_too_large_to_send_from_a_paired_device_is_refused_without_creating_it() {
    let messages: Vec<Value> = (0..6)
        .map(|index| {
            json!({
                "role": if index % 2 == 0 { "user" } else { "assistant" },
                "content": index.to_string().repeat(190_000),
            })
        })
        .collect();
    let app = fixture(FixtureOptions {
        messages: Value::Array(messages),
        forks: Some(Box::new(store_forks)),
        ..FixtureOptions::default()
    });
    // The whole chat is too large to read at once, so a client pages it.
    let window = app.service.messages_window(&app.chat_id, None, 1).unwrap();
    let revision = window.get("revision").and_then(Value::as_str).unwrap().to_owned();
    let source = app.store.get(&app.chat_id).unwrap().unwrap();
    let last_reply =
        source.get("messages").and_then(Value::as_array).unwrap().last().unwrap().get("id").cloned().unwrap();
    let input = json!({"messageId": last_reply, "position": "after"});
    let fork = || app.service.fork("device-1", &app.chat_id, &revision, "fork-key-000000000099", &input);
    let ids = || -> Vec<String> {
        app.store
            .list(None)
            .unwrap()
            .iter()
            .map(|chat| chat.get("id").and_then(Value::as_str).unwrap().to_owned())
            .collect()
    };

    assert_eq!(code_and_status(&fork().await.unwrap_err()), (ErrorCode::PayloadTooLarge, 413));
    assert_eq!(ids(), std::slice::from_ref(&app.chat_id));
    // A retry with the same key is refused like any replayed rejection, and still creates nothing.
    assert_eq!(code_and_status(&fork().await.unwrap_err()), (ErrorCode::InternalError, 409));
    assert_eq!(ids().len(), 1);
}

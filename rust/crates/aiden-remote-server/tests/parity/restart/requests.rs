//! rust-only: the chat and schedule services over the host's saved record of phone requests
//! (`options.idempotency`, `options.persistIdempotency`), before and after a restart.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_chats::store::{AppendMeta, ChatStore, NewChat};
use aiden_json::{Object, Value, json};
use aiden_remote_host::operations::{OperationLedger, ProfileOperations};
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::chats::{ChatBackend, ChatBots, ChatService, ChatServiceDeps};
use aiden_remote_server::schedules::SavedScheduleOperations;
use aiden_schedule::AidenRemoteScheduleService;
use aiden_schedule::types::ScheduledTask;

use crate::chats_fixture::{Catalog, CountingRandom, FakeTurns};
use crate::schedule_triggers_router::TriggerRouterApp;

/// How the store's writes end.
#[derive(Clone, Copy, PartialEq)]
enum Writes {
    Work,
    /// The write lands and then reports a failure.
    LandThenFail,
    /// The store cannot tell whether the write landed.
    Unknown,
}

struct Backend {
    store: Arc<ChatStore>,
    writes: Writes,
    attempts: Arc<AtomicU64>,
}

fn failed(error: impl std::fmt::Display) -> HostError {
    HostError::msg(error.to_string())
}

impl ChatBackend for Backend {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        self.store.list_summary_metadata().map_err(failed)
    }
    fn list_all(&self) -> HostResult<Vec<Object>> {
        self.store.list(None).map_err(failed)
    }
    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        self.store.list_regular(workspace_id).map_err(failed)
    }
    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        self.store.get(chat_id).map_err(failed)
    }
    fn create(&self, workspace_id: &str, _provider_id: Option<&str>, _model: Option<&str>) -> HostResult<Object> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if self.writes == Writes::Unknown {
            return Err(failed(aiden_chats::store::ChatStoreError::ReconciliationRequired { chat_id: "c".to_owned() }));
        }
        let chat = NewChat { workspace_id: Some(workspace_id.to_owned()), ..NewChat::default() };
        self.store.create(chat).map_err(failed)
    }
    fn append(&self, chat_id: &str, message: &Value, _provider_id: &str, _model: &str) -> HostResult<Object> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if self.writes == Writes::Unknown {
            return Err(HostError::msg(aiden_chats::append_commit::append_reconciliation_required_message()));
        }
        let saved = self.store.append_message(chat_id, message, AppendMeta::default()).map_err(failed)?;
        if self.writes == Writes::LandThenFail { Err(HostError::msg("the folder was not flushed")) } else { Ok(saved) }
    }
}

fn operations(root: &Path) -> OperationLedger {
    let clock = Arc::new(aiden_core::FakeClock::new(5_000));
    ProfileOperations::desktop(root, clock, Arc::new(aiden_remote_crypto::OsRandom)).open().unwrap()
}

/// One start of the host over the profile at `root`.
struct Started {
    service: ChatService,
    attempts: Arc<AtomicU64>,
    turns: Arc<FakeTurns>,
    store: Arc<ChatStore>,
}

fn start(root: &Path, writes: Writes) -> Started {
    std::fs::create_dir_all(root.join("chats")).unwrap();
    let store = Arc::new(ChatStore::new(root.join("chats"), Default::default()));
    let attempts = Arc::new(AtomicU64::new(0));
    let turns = Arc::new(FakeTurns::default());
    let now = Arc::new(|| 5_000i64) as Arc<dyn Fn() -> i64 + Send + Sync>;
    let ids = AtomicU64::new(0);
    let streams = StreamOptions::new(now.clone(), Arc::new(|_, _| true), Arc::new(|_, _, _, _| true));
    let service = ChatService::new(ChatServiceDeps {
        store: Arc::new(Backend { store: store.clone(), writes, attempts: attempts.clone() }),
        streams: StreamService::new(streams).unwrap(),
        models: Arc::new(Catalog),
        turns: turns.clone(),
        now,
        random: Arc::new(CountingRandom(AtomicU64::new(1))),
        uuid: Arc::new(move || format!("{:08}", ids.fetch_add(1, Ordering::SeqCst))),
    })
    .unwrap()
    .with_bots(ChatBots { turn_preflight: Some(Arc::new(|_| Box::pin(async { Ok(false) }))), ..ChatBots::default() })
    .with_operations(&operations(root));
    Started { service, attempts, turns, store }
}

fn chat_in(store: &ChatStore) -> String {
    let chat = store.create(NewChat { workspace_id: Some("workspace-1".to_owned()), ..NewChat::default() }).unwrap();
    chat.get("id").and_then(Value::as_str).unwrap().to_owned()
}

const CREATE: &str = "create-chat-key-0001";
const SEND: &str = "send-message-key-0001";

#[tokio::test]
async fn chat_requests_are_answered_from_the_saved_record_after_a_restart() {
    let root = tempfile::tempdir().unwrap();
    let new_chat = json!({ "workspaceId": "workspace-1" });
    let hello = json!({ "text": "Hello" });
    let before = start(root.path(), Writes::Work);
    let chat = before.service.create("device-1", CREATE, &new_chat).await.unwrap();
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap();
    let sent = before.service.start_turn("device-1", chat_id, SEND, &hello).await.unwrap();
    drop(before.service);

    let after = start(root.path(), Writes::Work);
    assert_eq!(after.service.create("device-1", CREATE, &new_chat).await.unwrap().get("id"), chat.get("id"));
    assert_eq!(after.service.start_turn("device-1", chat_id, SEND, &hello).await.unwrap(), sent);
    assert_eq!(after.attempts.load(Ordering::SeqCst), 0, "nothing was written again");
    assert!(after.turns.started.lock().unwrap().is_empty(), "the model was not asked again");
    // Another phone's request with the same key is its own.
    after.service.create("device-2", CREATE, &new_chat).await.unwrap();
    assert_eq!(after.store.list(None).unwrap().len(), 2);
}

/// `appendChatMessageWithReconciliation` (`main/services/chat-append-commit.ts`).
#[tokio::test]
async fn a_message_that_landed_although_the_store_failed_is_sent() {
    let root = tempfile::tempdir().unwrap();
    let host = start(root.path(), Writes::LandThenFail);
    let chat_id = chat_in(&host.store);
    host.service.start_turn("device-1", &chat_id, SEND, &json!({ "text": "Hello" })).await.unwrap();
    assert_eq!(host.turns.started.lock().unwrap().len(), 1);
}

/// `AidenRemoteOperationUnknownOutcomeError`: a request nobody can say ran is never run again,
/// also not by the next start.
#[tokio::test]
async fn a_request_whose_write_nobody_can_confirm_is_never_run_again() {
    let root = tempfile::tempdir().unwrap();
    let host = start(root.path(), Writes::Unknown);
    let chat_id = chat_in(&host.store);
    let (new_chat, hello) = (json!({ "workspaceId": "workspace-1" }), json!({ "text": "Hello" }));
    host.service.create("device-1", CREATE, &new_chat).await.unwrap_err();
    host.service.start_turn("device-1", &chat_id, SEND, &hello).await.unwrap_err();
    assert_eq!(host.attempts.load(Ordering::SeqCst), 2);
    drop(host.service);

    let after = start(root.path(), Writes::Work);
    // A create is remembered as failed (`aiden-remote-chats.ts:3061`), a message as undecided
    // (`:4095`).
    let create = after.service.create("device-1", CREATE, &new_chat).await.unwrap_err();
    assert_eq!(create.code(), Some(ErrorCode::InternalError), "{create:?}");
    let send = after.service.start_turn("device-1", &chat_id, SEND, &hello).await.unwrap_err();
    assert_eq!(send.code(), Some(ErrorCode::IdempotencyInFlight), "{send:?}");
    assert_eq!(after.attempts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_schedule_request_is_answered_from_the_saved_record_after_a_restart() {
    let root = tempfile::tempdir().unwrap();
    let task = ScheduledTask {
        id: "task-1".into(),
        name: "Morning".into(),
        enabled: true,
        cron: "0 9 * * *".into(),
        timezone: "UTC".into(),
        ..ScheduledTask::default()
    };
    let app = TriggerRouterApp::new(vec![task]);
    let start = || {
        AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 5_000)), None)
            .with_operations(Arc::new(SavedScheduleOperations::new(&operations(root.path()))))
    };
    let paused = start().pause("device-1", "task-1", "rev-1", "pause-task-key-001").await.unwrap();
    let ran = start().run("device-1", "task-1", "rev-1", "run-task-key-00001").await.unwrap();
    // Resumed on the computer since; the phone's late retry must not pause it again.
    aiden_schedule::RemoteScheduleAppPort::resume(app.as_ref(), "task-1", None).await.unwrap();
    assert_eq!(start().pause("device-1", "task-1", "rev-1", "pause-task-key-001").await.unwrap(), paused);
    assert_eq!(start().run("device-1", "task-1", "rev-1", "run-task-key-00001").await.unwrap(), ran);
    assert!(aiden_schedule::RemoteScheduleAppPort::get(app.as_ref(), "task-1").await.unwrap().enabled);
    let other = start().pause("device-1", "task-1", "rev-2", "pause-task-key-001").await.unwrap_err();
    assert_eq!((other.code, other.status), ("idempotency_conflict", 409));
}

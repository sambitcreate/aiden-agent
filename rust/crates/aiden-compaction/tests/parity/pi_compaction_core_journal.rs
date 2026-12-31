//! port-of: main/services/pi-compaction-core.test.ts
//!
//! Journal and chat-synchronization cases (v0.2): the Pi v4 JSONL session, its private store,
//! markers/transactions, quarantine, the v3 → v4 migration (promotion, backup, receipt,
//! disposable empty scaffolding) and the coordinator's committed-failed-turn repair and retry
//! reconciliation. The skills-projection cases stay excluded.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::session::{
    CompactionAppend, EntryKind, PI_TRANSACTION_MARKER, SessionContext, SessionEntry, SessionError, SessionPort,
};
use aiden_agent_runtime::{CompactionFailure, CompactionPort};
use aiden_agent_testkit::{clock, ids, memory_session, message_text};
use aiden_compaction::Coordinator;
use aiden_compaction::chat_sync::{
    AIDEN_CHAT_MESSAGE_MARKER, append_pi_messages, begin_pi_generation_turn, begin_pi_visible_turn_lease,
    sync_chat_messages_to_pi_session,
};
use aiden_compaction::coordinator::{CoordinatorOptions, ProviderRetry};
use aiden_compaction::engine::CompactionSettings;
use aiden_compaction::session_migration::migrate_pi_session_journal;
use aiden_compaction::session_store::{JournalRoot, PiCompactionSessionStore};
use aiden_compaction::visible_projection::{
    ON_DEMAND_DECLARED_ENTRY, on_demand_declared_of_branch, project_visible_history_without_skills,
};
use aiden_generation_core::messages::PiModelRef;
use aiden_json::{JsString, Value, json};
use aiden_testkit::TempRoot;
use async_trait::async_trait;
use tokio::sync::oneshot;

fn model() -> PiModelRef {
    PiModelRef { id: "faux".into(), api: "openai-completions".into(), provider: "faux".into() }
}

fn chat(id: &str, role: &str, content: &str, created_at: f64) -> aiden_protocol::ChatMessage {
    aiden_json::from_value(json!({
        "id": id, "role": role, "content": content, "createdAt": created_at,
    }))
    .unwrap()
}

fn assistant(text: &str, timestamp: f64) -> AgentMessage {
    let value = json!({
        "role": "assistant",
        "content": [{ "type": "text", "text": text }],
        "api": "openai-completions",
        "provider": "faux",
        "model": "faux",
        "usage": { "input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 2,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } },
        "stopReason": "stop",
        "timestamp": timestamp,
    });
    aiden_json::from_value(value).unwrap()
}

fn empty() -> BTreeMap<String, Vec<AgentMessage>> {
    BTreeMap::new()
}

fn no_overrides() -> BTreeMap<String, JsString> {
    BTreeMap::new()
}

fn no_preceding() -> BTreeMap<String, Vec<(String, Value)>> {
    BTreeMap::new()
}

fn open_store(root: &Path) -> Arc<PiCompactionSessionStore> {
    Arc::new(PiCompactionSessionStore::new(root, clock(), ids()))
}

fn user(text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::user_text(text, timestamp)
}

fn roles(context: &SessionContext) -> Vec<&'static str> {
    context.messages.iter().map(AgentMessage::role).collect()
}

/// A session wrapper whose selected operations fail (the TS tests monkey-patch methods).
struct Failing {
    inner: Arc<dyn SessionPort>,
    /// Fail `append_message` on this 1-based call (0 = never).
    fail_append: AtomicUsize,
    append_calls: AtomicUsize,
    /// Fail `append_custom_entry` while set (marker tests).
    fail_marker: AtomicBool,
    /// Fail the `commit` phase of transaction markers (enclosing repair tests).
    fail_commit: AtomicBool,
    /// Fail `leaf_id`.
    fail_leaf: AtomicBool,
}

impl Failing {
    fn new(inner: Arc<dyn SessionPort>) -> Self {
        Self {
            inner,
            fail_append: AtomicUsize::new(0),
            append_calls: AtomicUsize::new(0),
            fail_marker: AtomicBool::new(false),
            fail_commit: AtomicBool::new(false),
            fail_leaf: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl SessionPort for Failing {
    fn session_id(&self) -> String {
        self.inner.session_id()
    }
    async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError> {
        let call = self.append_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_append.load(Ordering::SeqCst) == call {
            return Err(SessionError("injected batch failure".into()));
        }
        self.inner.append_message(message).await
    }
    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
        self.inner.append_compaction(compaction).await
    }
    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.inner.append_branch_summary(from_id, summary).await
    }
    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        if custom_type == AIDEN_CHAT_MESSAGE_MARKER && self.fail_marker.load(Ordering::SeqCst) {
            return Err(SessionError("injected marker failure".into()));
        }
        if custom_type == PI_TRANSACTION_MARKER
            && self.fail_commit.load(Ordering::SeqCst)
            && data.get("phase").and_then(Value::as_str) == Some("commit")
        {
            return Err(SessionError("injected enclosing commit repair failure".into()));
        }
        self.inner.append_custom_entry(custom_type, data).await
    }
    async fn build_context(&self) -> Result<SessionContext, SessionError> {
        self.inner.build_context().await
    }
    async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError> {
        self.inner.branch().await
    }
    async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError> {
        self.inner.entries().await
    }
    async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
        if self.fail_leaf.load(Ordering::SeqCst) {
            return Err(SessionError("PRIVATE_LEAF_CANARY".into()));
        }
        self.inner.leaf_id().await
    }
    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
        self.inner.move_to(id).await
    }
}

/// ts: chat synchronization is idempotent and markers stay out of context
#[tokio::test]
async fn chat_synchronization_is_idempotent_and_markers_stay_out_of_context() {
    let session = memory_session("compaction-test");
    let messages = [chat("user-1", "user", "Hello", 10.0), chat("assistant-1", "assistant", "Hi", 20.0)];
    for _ in 0..2 {
        sync_chat_messages_to_pi_session(
            session.as_ref(),
            &messages,
            &model(),
            &no_overrides(),
            &empty(),
            &no_preceding(),
        )
        .await
        .unwrap();
    }
    let entries = session.entries().await.unwrap();
    assert_eq!(entries.iter().filter(|e| matches!(e.kind, EntryKind::Message { .. })).count(), 2);
    assert_eq!(
        entries
            .iter()
            .filter(
                |e| matches!(&e.kind, EntryKind::Custom { custom_type, .. } if custom_type == AIDEN_CHAT_MESSAGE_MARKER)
            )
            .count(),
        2
    );
    assert_eq!(session.build_context().await.unwrap().messages.len(), 2);
}

/// ts: host messages that follow a chat message are journaled right after it, once
#[tokio::test]
async fn host_messages_that_follow_a_chat_message_are_journaled_right_after_it_once() {
    let session = memory_session("compaction-test");
    let prompt = chat("user-1", "user", "Hello", 10.0);
    let reply = chat("assistant-1", "assistant", "Hi", 20.0);
    let hook: AgentMessage = aiden_json::from_value(json!({
        "role": "custom", "customType": "aiden.hook-context.v1",
        "content": "[Aiden hook] ticket: OPS-12", "display": false, "timestamp": 10,
    }))
    .unwrap();
    let mut following = empty();
    following.insert("user-1".into(), vec![hook]);
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        std::slice::from_ref(&prompt),
        &model(),
        &no_overrides(),
        &following,
        &no_preceding(),
    )
    .await
    .unwrap();
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &[prompt],
        &model(),
        &no_overrides(),
        &following,
        &no_preceding(),
    )
    .await
    .unwrap();
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &[chat("user-1", "user", "Hello", 10.0), reply],
        &model(),
        &no_overrides(),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();
    let sent = session.build_context().await.unwrap();
    assert_eq!(sent.messages.iter().map(AgentMessage::role).collect::<Vec<_>>(), ["user", "custom", "assistant"]);
    assert!(aiden_json::to_string(&json!({ "m": sent.messages[1] })).contains("OPS-12"));
}

/// ts: entries that precede a chat message share its append: before it, once, and never alone
#[tokio::test]
async fn entries_that_precede_a_chat_message_share_its_append_before_it_once_and_never_alone() {
    let session = memory_session("compaction-test");
    let failing = Arc::new(Failing::new(session.clone()));
    failing.fail_marker.store(true, Ordering::SeqCst);
    let prompt = chat("user-1", "user", "Hello", 10.0);
    let head = |n: f64| vec![("test.head".to_owned(), json!({ "n": n }))];
    let mut preceding = no_preceding();
    preceding.insert("user-1".into(), head(1.0));
    let error = sync_chat_messages_to_pi_session(
        failing.as_ref(),
        std::slice::from_ref(&prompt),
        &model(),
        &no_overrides(),
        &empty(),
        &preceding,
    )
    .await
    .unwrap_err();
    assert!(error.0.contains("marker failure"));
    let heads = |entries: &[SessionEntry]| {
        entries
            .iter()
            .filter(|e| matches!(&e.kind, EntryKind::Custom { custom_type, .. } if custom_type == "test.head"))
            .count()
    };
    assert_eq!(heads(&session.branch().await.unwrap()), 0, "no head is left without its prompt");
    failing.fail_marker.store(false, Ordering::SeqCst);
    sync_chat_messages_to_pi_session(
        failing.as_ref(),
        std::slice::from_ref(&prompt),
        &model(),
        &no_overrides(),
        &empty(),
        &preceding,
    )
    .await
    .unwrap();
    let mut other = no_preceding();
    other.insert("user-1".into(), head(2.0));
    sync_chat_messages_to_pi_session(failing.as_ref(), &[prompt], &model(), &no_overrides(), &empty(), &other)
        .await
        .unwrap();
    let branch = session.branch().await.unwrap();
    let head_index = branch
        .iter()
        .position(|e| matches!(&e.kind, EntryKind::Custom { custom_type, .. } if custom_type == "test.head"))
        .unwrap();
    let message_index = branch.iter().position(|e| matches!(e.kind, EntryKind::Message { .. })).unwrap();
    assert!(head_index < message_index, "the head precedes its prompt");
    assert!(heads(&branch) == 1, "a retry with a different head records neither");
}

/// ts: chat synchronization keeps historical images model-neutral
#[tokio::test]
async fn chat_synchronization_keeps_historical_images_model_neutral() {
    let session = memory_session("compaction-test");
    let message: aiden_protocol::ChatMessage = aiden_json::from_value(json!({
        "id": "image-user", "role": "user", "content": "Inspect this image", "createdAt": 10,
        "attachments": [{ "id": "image-1", "kind": "image", "name": "screen.png", "mimeType": "image/png",
            "size": 128, "data": "private-image-data" }],
    }))
    .unwrap();
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &[message],
        &model(),
        &no_overrides(),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();
    let context = session.build_context().await.unwrap();
    assert!(aiden_json::to_string(&json!({ "m": context.messages })).contains("private-image-data"));
}

/// ts: chat synchronization rolls back a message when its marker append fails
#[tokio::test]
async fn chat_synchronization_rolls_back_a_message_when_its_marker_append_fails() {
    let session = memory_session("compaction-test");
    let failing = Arc::new(Failing::new(session.clone()));
    failing.fail_marker.store(true, Ordering::SeqCst);
    let message = chat("user-atomic", "user", "Only once", 10.0);
    let error = sync_chat_messages_to_pi_session(
        failing.as_ref(),
        std::slice::from_ref(&message),
        &model(),
        &no_overrides(),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap_err();
    assert!(error.0.contains("marker failure"));
    assert_eq!(session.build_context().await.unwrap().messages.len(), 0);
    failing.fail_marker.store(false, Ordering::SeqCst);
    sync_chat_messages_to_pi_session(
        failing.as_ref(),
        &[message],
        &model(),
        &no_overrides(),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();
    assert_eq!(roles(&session.build_context().await.unwrap()), vec!["user"]);
}

/// ts: Pi message batches roll back partial appends before a safe retry
#[tokio::test]
async fn pi_message_batches_roll_back_partial_appends_before_a_safe_retry() {
    let session = memory_session("compaction-test");
    let failing = Arc::new(Failing::new(session.clone()));
    failing.fail_append.store(2, Ordering::SeqCst);
    let first = user("first", 10.0);
    let second = assistant("second", 20.0);
    let error = append_pi_messages(failing.as_ref(), &[first.clone(), second.clone()], None).await.unwrap_err();
    assert!(error.0.contains("batch failure"));
    assert_eq!(session.build_context().await.unwrap().messages.len(), 0);
    failing.fail_append.store(0, Ordering::SeqCst);
    append_pi_messages(failing.as_ref(), &[first, second], None).await.unwrap();
    assert_eq!(roles(&session.build_context().await.unwrap()), vec!["user", "assistant"]);
}

/// ts: visible-turn lease fails closed when its source leaf cannot be read
#[tokio::test]
async fn visible_turn_lease_fails_closed_when_its_source_leaf_cannot_be_read() {
    let session = memory_session("compaction-test");
    let failing = Arc::new(Failing::new(session));
    failing.fail_leaf.store(true, Ordering::SeqCst);
    let errors = Arc::new(Mutex::new(Vec::new()));
    let seen = errors.clone();
    let mut lease = begin_pi_visible_turn_lease(
        failing.as_ref(),
        Some(&move |error: &SessionError| seen.lock().unwrap().push(error.0.clone())),
    )
    .await;
    assert!(!lease.started());
    assert_eq!(errors.lock().unwrap().len(), 1);
    let commit = lease.commit("visible-id", false).await.unwrap_err();
    assert!(commit.0.contains("transaction did not start"));
    lease.rollback().await.unwrap();
}

/// ts: visible assistant synchronization reconciles a committed unmarked Pi tail
#[tokio::test]
async fn visible_assistant_synchronization_reconciles_a_committed_unmarked_pi_tail() {
    let session = memory_session("compaction-test");
    append_pi_messages(session.as_ref(), &[assistant("Recovered exactly once", 20.0)], None).await.unwrap();
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &[chat("assistant-recovered", "assistant", "Recovered exactly once", 21.0)],
        &model(),
        &no_overrides(),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();
    let branch = session.branch().await.unwrap();
    assert_eq!(branch.iter().filter(|e| matches!(e.kind, EntryKind::Message { .. })).count(), 1);
    assert_eq!(
        branch
            .iter()
            .filter(
                |e| matches!(&e.kind, EntryKind::Custom { custom_type, .. } if custom_type == AIDEN_CHAT_MESSAGE_MARKER)
            )
            .count(),
        1
    );
}

/// ts: journal synchronization stores the exact enriched skill turn once
#[tokio::test]
async fn journal_synchronization_stores_the_exact_enriched_skill_turn_once() {
    let session = memory_session("compaction-test");
    let message = chat("skill-user", "user", "Review this", 10.0);
    let enriched = "<skill>Exact private instructions</skill>\n\nReview this";
    let mut overrides = no_overrides();
    overrides.insert(message.id.clone(), JsString::from(enriched));
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        std::slice::from_ref(&message),
        &model(),
        &overrides,
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &[message],
        &model(),
        &no_overrides(),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();
    let context = session.build_context().await.unwrap();
    assert_eq!(context.messages.len(), 1);
    assert_eq!(message_text(&context.messages[0]), enriched);
}

/// ts: durable journals are private and delete with their chat
#[tokio::test]
async fn durable_journals_are_private_and_delete_with_their_chat() {
    use std::os::unix::fs::PermissionsExt;
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    let session = store.open_chat("chat-privacy-test").await.unwrap();
    session.append_message(&user("private", 1.0)).await.unwrap();
    let path = session.path().to_path_buf();
    assert_eq!(std::fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    store.delete_chat("chat-privacy-test").await.unwrap();
    assert!(!path.exists());
}

/// ts: deleteChat waits for an in-flight quarantine instead of refusing, even when its recovery failed
#[tokio::test]
async fn delete_chat_waits_for_an_in_flight_quarantine_instead_of_refusing_even_when_its_recovery_failed() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    let session = store.open_chat("chat-quarantined-pending").await.unwrap();
    session.append_message(&user("interrupted", 1.0)).await.unwrap();
    let pending_path = session.path().to_path_buf();
    let (release, wait) = oneshot::channel();
    store.quarantine_chat_until_recovered("chat-quarantined-pending", async move {
        wait.await.map_err(|_| "recovery failed".to_owned())
    });
    let deleting = {
        let store = store.clone();
        tokio::spawn(async move { store.delete_chat("chat-quarantined-pending").await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(!deleting.is_finished(), "deletion waits for the recovery to settle");
    release.send(()).unwrap();
    deleting.await.unwrap().unwrap();
    assert!(!pending_path.exists());
    assert!(!store.has_chat_history("chat-quarantined-pending").await.unwrap());

    let failed = store.open_chat("chat-quarantined-failed").await.unwrap();
    failed.append_message(&user("unrecoverable", 1.0)).await.unwrap();
    let failed_path = failed.path().to_path_buf();
    store.quarantine_chat_until_recovered("chat-quarantined-failed", async { Err("recovery failed".to_owned()) });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    store.delete_chat("chat-quarantined-failed").await.unwrap();
    assert!(!failed_path.exists());
    assert!(!store.has_chat_history("chat-quarantined-failed").await.unwrap());
}

/// ts: journal quarantine blocks reuse until recovery settles
#[tokio::test]
async fn journal_quarantine_blocks_reuse_until_recovery_settles() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    store.open_chat("chat-quarantine").await.unwrap();
    let (release, wait) = oneshot::channel();
    store.quarantine_chat_until_recovered("chat-quarantine", async move {
        wait.await.map_err(|_| "recovery failed".to_owned())
    });
    let error = store.open_chat("chat-quarantine").await.unwrap_err();
    assert!(error.to_string().contains("indeterminate write"));
    release.send(()).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(store.open_chat("chat-quarantine").await.is_ok());
    store.quarantine_chat_until_recovered("chat-quarantine", async { Err("recovery failed".to_owned()) });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let error = store.open_chat("chat-quarantine").await.unwrap_err();
    assert!(error.to_string().contains("indeterminate write"));
}

/// ts: reopen rolls back a transaction interrupted by process death
#[tokio::test]
async fn reopen_rolls_back_a_transaction_interrupted_by_process_death() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let first = open_store(&root).open_chat("chat-crash-test").await.unwrap();
    first.append_message(&user("committed", 10.0)).await.unwrap();
    first
        .append_custom_entry(
            aiden_agent_runtime::session::PI_TRANSACTION_MARKER,
            json!({ "transactionId": "interrupted", "phase": "begin" }),
        )
        .await
        .unwrap();
    first.append_message(&user("partial duplicate", 20.0)).await.unwrap();
    let reopened = open_store(&root).open_chat("chat-crash-test").await.unwrap();
    assert_eq!(roles(&reopened.build_context().await.unwrap()), vec!["user"]);
    assert_eq!(message_text(&reopened.build_context().await.unwrap().messages[0]), "committed");
}

/// ts: reopen rolls back a Pi batch until visible persistence commits the turn
#[tokio::test]
async fn reopen_rolls_back_a_pi_batch_until_visible_persistence_commits_the_turn() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let first = open_store(&root).open_chat("chat-turn-crash").await.unwrap();
    first.append_message(&user("visible user", 10.0)).await.unwrap();
    begin_pi_generation_turn(first.as_ref()).await.unwrap();
    append_pi_messages(first.as_ref(), &[assistant("invisible assistant", 20.0)], None).await.unwrap();
    let reopened = open_store(&root).open_chat("chat-turn-crash").await.unwrap();
    assert_eq!(roles(&reopened.build_context().await.unwrap()), vec!["user"]);
}

/// ts: newest corrupt duplicate is quarantined and older valid history reopens
#[tokio::test]
async fn newest_corrupt_duplicate_is_quarantined_and_older_valid_history_reopens() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    let older = store.open_chat("chat-fallback-test").await.unwrap();
    older.append_message(&user("older valid", 10.0)).await.unwrap();
    let older_path = older.path().to_path_buf();
    let newer = older_path.with_file_name("9999-12-31T23-59-59-999Z_chat-fallback-test.jsonl");
    let mut bytes = std::fs::read(&older_path).unwrap();
    bytes.extend_from_slice(b"{not-json\n");
    std::fs::write(&newer, bytes).unwrap();
    let reopened = open_store(&root).open_chat("chat-fallback-test").await.unwrap();
    assert!(
        aiden_json::to_string(&json!({ "m": reopened.build_context().await.unwrap().messages }))
            .contains("older valid")
    );
}

/// ts: corrupt indexed headers delete with private chat data
#[tokio::test]
async fn corrupt_indexed_headers_delete_with_private_chat_data() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    let session = store.open_chat("chat-corrupt-delete").await.unwrap();
    session.append_message(&user("PRIVATE BODY", 10.0)).await.unwrap();
    let path = session.path().to_path_buf();
    let text = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<&str> = text.split('\n').collect();
    lines[0] = r#"{broken-header,"chatId":"chat-corrupt-delete"}"#;
    std::fs::write(&path, lines.join("\n")).unwrap();
    store.delete_chat("chat-corrupt-delete").await.unwrap();
    assert!(!path.exists());
}

/// ts: deleting one chat never matches another journal's body text
#[tokio::test]
async fn deleting_one_chat_never_matches_another_journals_body_text() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    store.open_chat("chat-a").await.unwrap();
    let other = store.open_chat("chat-b").await.unwrap();
    other.append_message(&user(r#"{"chatId":"chat-a","id":"chat-a"}"#, 10.0)).await.unwrap();
    let other_path = other.path().to_path_buf();
    store.delete_chat("chat-a").await.unwrap();
    assert!(other_path.is_file());
}

/// ts: reopen repairs a torn final JSONL line and retains the committed prefix
#[tokio::test]
async fn reopen_repairs_a_torn_final_jsonl_line_and_retains_the_committed_prefix() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let first = open_store(&root).open_chat("chat-torn-tail").await.unwrap();
    first.append_message(&user("durable prefix", 10.0)).await.unwrap();
    let path = first.path().to_path_buf();
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"type\":\"custom\",\"id\":\"torn");
    std::fs::write(&path, bytes).unwrap();
    let reopened = open_store(&root).open_chat("chat-torn-tail").await.unwrap();
    assert!(
        aiden_json::to_string(&json!({ "m": reopened.build_context().await.unwrap().messages }))
            .contains("durable prefix")
    );
    assert!(std::fs::read_to_string(&path).unwrap().ends_with('\n'));
}

/// ts: startup reconciliation removes indexed orphan journals
#[tokio::test]
async fn startup_reconciliation_removes_indexed_orphan_journals() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    let orphan = store.open_chat("chat-orphan-test").await.unwrap();
    let path = orphan.path().to_path_buf();
    store.reconcile_chats(&std::collections::BTreeSet::new()).await.unwrap();
    assert!(!path.exists());
}

/// ts: a torn journal index is set aside intact and indexed journals are still deleted
#[tokio::test]
async fn a_torn_journal_index_is_set_aside_intact_and_indexed_journals_are_still_deleted() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    let doomed = store.open_chat("chat-torn-index-a").await.unwrap();
    let doomed_path = doomed.path().to_path_buf();
    let index_path = root.join("aiden-journal-index.json");
    let original = std::fs::read_to_string(&index_path).unwrap();
    let torn = &original[..original.len().min(12)];
    std::fs::write(&index_path, torn).unwrap();
    store.open_chat("chat-torn-index-b").await.unwrap();
    let preserved: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|e| e.file_name().to_string_lossy().to_string()))
        .filter(|name| name.starts_with(".aiden-journal-index.json.") && name.ends_with(".corrupt"))
        .collect();
    assert_eq!(preserved.len(), 1);
    assert_eq!(std::fs::read_to_string(root.join(&preserved[0])).unwrap(), torn);
    let index = aiden_json::parse(&std::fs::read_to_string(&index_path).unwrap()).unwrap();
    assert!(index.get("chats").is_some());
    store.delete_chat("chat-torn-index-a").await.unwrap();
    assert!(!doomed_path.exists());
}

/// ts: header-only sessions created by old empty-chat reads are empty, but private body entries preserve them
#[tokio::test]
async fn header_only_sessions_created_by_old_empty_chat_reads_are_empty_but_private_body_entries_preserve_them() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    let session = store.open_chat("empty-chat-read").await.unwrap();
    assert!(store.has_chat_history("empty-chat-read").await.unwrap(), "an active session stays protected");
    assert!(!open_store(&root).has_chat_history("empty-chat-read").await.unwrap());
    let path = session.path().to_path_buf();
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(" \t\n\r\n");
    std::fs::write(&path, text).unwrap();
    assert!(!open_store(&root).has_chat_history("empty-chat-read").await.unwrap());
    session.append_message(&user("private retained work", 1.0)).await.unwrap();
    assert!(open_store(&root).has_chat_history("empty-chat-read").await.unwrap());
    assert!(std::fs::read_to_string(&path).unwrap().contains("private retained work"));
    std::fs::remove_file(&path).unwrap();
    assert!(
        open_store(&root).has_chat_history("empty-chat-read").await.unwrap(),
        "an unresolved indexed path stays protected"
    );
}

/// ts: private history inspection preserves indexed, current, legacy, and quarantined journals without opening sessions
#[tokio::test]
async fn private_history_inspection_preserves_indexed_current_legacy_and_quarantined_journals() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().to_path_buf();
    let failing = PiCompactionSessionStore::with_roots(
        JournalRoot::Failing("inspection must not initialize the repository".into()),
        root.clone(),
        clock(),
        ids(),
    );
    assert!(!failing.has_chat_history("empty").await.unwrap());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    std::fs::write(
        root.join("aiden-journal-index.json"),
        aiden_json::to_string(&json!({ "version": 1, "chats": { "indexed": [root.join("old.jsonl.corrupt-1")] } })),
    )
    .unwrap();
    assert!(failing.has_chat_history("indexed").await.unwrap());
    std::fs::remove_file(root.join("aiden-journal-index.json")).unwrap();
    for (chat_id, file, version) in [
        ("current", "current.jsonl", 4.0),
        ("legacy", "legacy.jsonl", 3.0),
        ("backup", "legacy.jsonl.v3-backup", 3.0),
        ("quarantine", "current.jsonl.corrupt-1", 4.0),
    ] {
        let mut header = json!({
            "version": version,
            "id": chat_id,
            "metadata": { "kind": "aiden-chat-compaction-v1", "chatId": chat_id },
        });
        if version == 4.0 {
            header.as_object_mut().unwrap().insert("kind", Value::from("header"));
        } else {
            header.as_object_mut().unwrap().insert("type", Value::from("session"));
        }
        let contents = format!("{}\n{{\"private\":\"untouched\"}}\n", aiden_json::to_string(&header));
        std::fs::write(root.join(file), &contents).unwrap();
        assert!(failing.has_chat_history(chat_id).await.unwrap());
        assert_eq!(std::fs::read_to_string(root.join(file)).unwrap(), contents);
    }
    assert!(!failing.has_chat_history("unrelated-empty").await.unwrap());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 4);
    let header = json!({
        "kind": "header", "version": 4.0, "id": "multibyte-body",
        "metadata": { "kind": "aiden-chat-compaction-v1", "chatId": "multibyte-body" },
    });
    let header = aiden_json::to_string(&header);
    let mut contents = header.clone();
    contents.push('\n');
    contents.push_str(&"x".repeat(65_536 - header.len() - 2));
    contents.push('€');
    std::fs::write(root.join("multibyte.jsonl"), contents).unwrap();
    assert!(failing.has_chat_history("multibyte-body").await.unwrap());
    assert!(!failing.has_chat_history("still-unrelated").await.unwrap());
    failing.quarantine_chat_until_recovered("recovering", std::future::pending::<Result<(), String>>());
    assert!(failing.has_chat_history("recovering").await.unwrap());
}

/// ts: private history inspection fails closed on corrupt index, malformed journals, and unreadable paths
#[tokio::test]
async fn private_history_inspection_fails_closed_on_corrupt_index_malformed_journals_and_unreadable_paths() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().to_path_buf();
    let store = open_store(&root);
    let index_path = root.join("aiden-journal-index.json");
    for contents in
        [String::from("{broken"), aiden_json::to_string(&json!({ "version": 1, "chats": { "other": "not-an-array" } }))]
    {
        std::fs::write(&index_path, &contents).unwrap();
        assert!(store.has_chat_history("empty").await.is_err());
        assert_eq!(std::fs::read_to_string(&index_path).unwrap(), contents);
    }
    std::fs::remove_file(&index_path).unwrap();
    let journal = root.join("unknown.jsonl.corrupt-1");
    std::fs::write(&journal, "{broken private history").unwrap();
    assert!(store.has_chat_history("empty").await.is_err());
    assert_eq!(std::fs::read_to_string(&journal).unwrap(), "{broken private history");
    std::fs::remove_file(&journal).unwrap();
    std::os::unix::fs::symlink(root.join("missing-private-file"), &journal).unwrap();
    let error = store.has_chat_history("empty").await.unwrap_err();
    assert!(error.to_string().contains("symbolic link"));
    let absent = root.join("absent");
    assert!(!open_store(&absent).has_chat_history("empty").await.unwrap());
    assert!(!absent.exists());
}

/// ts: deleteChat keeps a failed recovery's quarantine until the journal deletion succeeds
#[tokio::test]
async fn delete_chat_keeps_a_failed_recoverys_quarantine_until_the_journal_deletion_succeeds() {
    use std::os::unix::fs::PermissionsExt;
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    let session = store.open_chat("chat-quarantined-undeletable").await.unwrap();
    session.append_message(&user("unrecoverable", 1.0)).await.unwrap();
    let journal = session.path().to_path_buf();
    store.quarantine_chat_until_recovered("chat-quarantined-undeletable", async { Err("recovery failed".to_owned()) });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let locked = journal.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    assert!(store.delete_chat("chat-quarantined-undeletable").await.is_err());
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(journal.exists());
    let error = store.open_chat("chat-quarantined-undeletable").await.unwrap_err();
    assert!(error.to_string().contains("indeterminate write"));
    store.delete_chat("chat-quarantined-undeletable").await.unwrap();
    assert!(!journal.exists());
    assert!(!store.has_chat_history("chat-quarantined-undeletable").await.unwrap());
    assert!(
        store.open_chat("chat-quarantined-undeletable").await.is_ok(),
        "a completed deletion releases the quarantine"
    );
}

/// ts: an unreadable journal index fails closed instead of being replaced
#[tokio::test]
async fn an_unreadable_journal_index_fails_closed_instead_of_being_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    store.open_chat("chat-unreadable-a").await.unwrap();
    let index_path = root.join("aiden-journal-index.json");
    let before = std::fs::read_to_string(&index_path).unwrap();
    std::fs::set_permissions(&index_path, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(store.reconcile_chats(&std::collections::BTreeSet::new()).await.is_err());
    assert!(store.open_chat("chat-unreadable-b").await.is_err());
    std::fs::set_permissions(&index_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(std::fs::read_to_string(&index_path).unwrap(), before);
}

// ---- v3 → v4 migration (`migratePiSessionJournal`) and disposable artifacts ----

fn write_private(path: &Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn v3_header(chat_id: &str, cwd: &Path) -> String {
    aiden_json::to_string(&json!({
        "type": "session",
        "version": 3,
        "id": chat_id,
        "timestamp": "2026-08-31T12:00:00.000Z",
        "cwd": cwd.display().to_string(),
        "metadata": { "kind": "aiden-chat-compaction-v1", "chatId": chat_id },
    }))
}

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

async fn history(store: &PiCompactionSessionStore, chat_id: &str) -> bool {
    store.has_chat_history(chat_id).await.unwrap()
}

/// ts: completed migration of an empty legacy journal is disposable with indexed backup and receipt
#[tokio::test]
async fn completed_migration_of_an_empty_legacy_journal_is_disposable_with_indexed_backup_and_receipt() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("aiden-pi-empty-migration");
    std::fs::create_dir_all(&root).unwrap();
    let chat_id = "empty-promoted-chat";
    let promoted = root.join("empty.jsonl");
    write_private(&promoted, &format!("{}\n", v3_header(chat_id, &root)));
    let migration = migrate_pi_session_journal(&promoted, chat_id, clock().as_ref(), ids().as_ref()).await.unwrap();
    assert_eq!(
        migration.receipt.get("counts").and_then(|counts| counts.get("entries")).and_then(Value::as_f64),
        Some(0.0)
    );
    let store = || PiCompactionSessionStore::new(&root, clock(), ids());
    assert!(!history(&store(), chat_id).await, "discovery recognizes actual empty migration scaffolding");
    let backup_path = PathBuf::from(migration.receipt.get("backupPath").and_then(Value::as_str).unwrap());
    let index = aiden_json::to_string(&json!({
        "version": 1,
        "chats": { chat_id: [
            promoted.display().to_string(),
            backup_path.clone(),
            migration.receipt_path.display().to_string(),
        ]},
    }));
    write_private(&root.join("aiden-journal-index.json"), &index);
    assert!(!history(&store(), chat_id).await, "indexed migration artifacts alone are not conversation history");
    let original_promoted = std::fs::read_to_string(&promoted).unwrap();
    let original_backup = std::fs::read_to_string(&backup_path).unwrap();
    let original_receipt = std::fs::read_to_string(&migration.receipt_path).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&promoted)
        .unwrap()
        .write_all(b"{\"private\":\"preserve additional content\"}\n")
        .unwrap();
    assert!(history(&store(), chat_id).await);
    write_private(&promoted, &original_promoted);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&backup_path)
        .unwrap()
        .write_all(b"{\"private\":\"preserve backup history\"}\n")
        .unwrap();
    assert!(history(&store(), chat_id).await);
    write_private(&backup_path, &original_backup);
    let mut invalid = migration.receipt.as_object().cloned().unwrap();
    invalid.insert("validation", Value::from("failed"));
    write_private(&migration.receipt_path, &aiden_json::to_string(&Value::Object(invalid)));
    assert!(history(&store(), chat_id).await);
    write_private(&migration.receipt_path, &original_receipt);
    std::fs::remove_file(&backup_path).unwrap();
    assert!(history(&store(), chat_id).await, "incomplete artifact sets remain protected");
    write_private(&backup_path, &original_backup);
    write_private(&migration.receipt_path, "{invalid receipt");
    assert!(store().has_chat_history(chat_id).await.is_err());
    assert_eq!(std::fs::read_to_string(&promoted).unwrap(), original_promoted);
}

/// ts: Pi 0.84.4 rollback backups count as history only when they hold conversation
#[tokio::test]
async fn pi_0_84_4_rollback_backups_count_as_history_only_when_they_hold_conversation() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("aiden-pi-084-backup-history");
    std::fs::create_dir_all(&root).unwrap();
    let inspect = |chat_id: &str| {
        let root = root.clone();
        let chat_id = chat_id.to_owned();
        async move { history(&PiCompactionSessionStore::new(&root, clock(), ids()), &chat_id).await }
    };
    let old_header = |chat_id: &str| {
        aiden_json::to_string(&json!({
            "kind": "header", "version": 4, "id": chat_id, "createdAt": 1,
            "cwd": root.display().to_string(),
            "metadata": { "kind": "aiden-chat-compaction-v1", "chatId": chat_id },
        }))
    };

    // An owned header-only journal promoted on open leaves a header-only backup.
    let empty = root.join("empty.jsonl");
    write_private(&empty, &format!("{}\n", old_header("empty-084")));
    aiden_agent_runtime::journal::upgrade_old_pi_v4_file(&empty).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("empty.jsonl.pi084-backup")).unwrap(),
        format!("{}\n", old_header("empty-084"))
    );
    assert!(!inspect("empty-084").await, "a header-only backup is not conversation history");

    // A backup with a private body stays protected even when the promoted file is gone.
    let with_body = root.join("body.jsonl");
    let body_source = format!(
        "{}\n{}\n",
        old_header("body-084"),
        aiden_json::to_string(&json!({
            "kind": "entry", "seq": 1, "id": "m", "parentId": null, "timestamp": 2, "type": "message",
            "message": { "role": "user", "content": "private", "timestamp": 2 },
        }))
    );
    write_private(&with_body, &body_source);
    aiden_agent_runtime::journal::upgrade_old_pi_v4_file(&with_body).unwrap();
    std::fs::remove_file(&with_body).unwrap();
    assert!(inspect("body-084").await);
    assert!(!inspect("unrelated-084").await);

    // An empty v3 journal migrated to v4 by 0.84.4 and then promoted again keeps only migration
    // scaffolding in both the promoted file and backup.
    let chat_id = "empty-migrated-084";
    let promoted = root.join("migrated.jsonl");
    write_private(&promoted, &format!("{}\n", v3_header(chat_id, &root)));
    migrate_pi_session_journal(&promoted, chat_id, clock().as_ref(), ids().as_ref()).await.unwrap();
    let current: Vec<Value> = std::fs::read_to_string(&promoted)
        .unwrap()
        .trim()
        .split('\n')
        .map(|line| aiden_json::parse(line).unwrap())
        .collect();
    let header = &current[0];
    let metadata_value = &current[1];
    let started = &current[3];
    let finished = &current[4];
    let v4: Vec<Value> = vec![
        json!({
            "kind": "header", "version": 4, "id": chat_id,
            "createdAt": header.get("createdAt").cloned().unwrap(),
            "cwd": header.get("cwd").cloned().unwrap(),
            "metadata": metadata_value.get("value").cloned().unwrap(),
        }),
        json!({ "kind": "lane", "seq": 1, "lane": "main", "leafId": null }),
        started.get("value").cloned().unwrap(),
        finished.get("value").cloned().unwrap(),
    ];
    let mut v4_text = String::new();
    for value in &v4 {
        v4_text.push_str(&aiden_json::to_string(value));
        v4_text.push('\n');
    }
    write_private(&promoted, &v4_text);
    aiden_agent_runtime::journal::upgrade_old_pi_v4_file(&promoted).unwrap();
    assert_eq!(std::fs::read_to_string(root.join("migrated.jsonl.pi084-backup")).unwrap(), v4_text);
    assert!(!inspect(chat_id).await, "0.84.4 migration scaffolding is disposable");
    std::fs::OpenOptions::new()
        .append(true)
        .open(root.join("migrated.jsonl.pi084-backup"))
        .unwrap()
        .write_all(b"{\"kind\":\"lane\",\"seq\":4,\"lane\":\"main\",\"leafId\":null}\n")
        .unwrap();
    assert!(inspect(chat_id).await, "any extra backup content is preserved");
}

/// ts: opening a chat promotes its legacy v3 journal before current repository discovery
#[tokio::test]
async fn opening_a_chat_promotes_its_legacy_v3_journal_before_current_repository_discovery() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let directory = root.join("--legacy--");
    std::fs::create_dir_all(&directory).unwrap();
    let journal_path = directory.join("legacy-chat.jsonl");
    let fixture_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../main/services/fixtures/pi-legacy/uncompacted.jsonl");
    let fixture = std::fs::read_to_string(fixture_path).unwrap();
    let mut lines: Vec<String> = fixture.split('\n').map(str::to_owned).collect();
    let mut header = aiden_json::parse(&lines[0]).unwrap().as_object().cloned().unwrap();
    header.insert("id", Value::from("chat-v3-open"));
    header.insert("cwd", Value::from(root.display().to_string()));
    header.insert("metadata", json!({ "kind": "aiden-chat-compaction-v1", "chatId": "chat-v3-open" }));
    lines[0] = aiden_json::to_string(&Value::Object(header));
    write_private(&journal_path, &lines.join("\n"));

    let session = PiCompactionSessionStore::new(&root, clock(), ids()).open_chat("chat-v3-open").await.unwrap();
    let context = session.build_context().await.unwrap();
    assert!(aiden_json::to_string(&aiden_json::to_value(&context.messages).unwrap()).contains("Inspect the image"));
    let first = std::fs::read_to_string(&journal_path).unwrap();
    let first = aiden_json::parse(first.split('\n').next().unwrap()).unwrap();
    assert_eq!(first.get("v").and_then(Value::as_f64), Some(4.0));
    assert_eq!(mode_of(Path::new(&format!("{}.v3-backup", journal_path.display()))), 0o600);
    assert_eq!(mode_of(Path::new(&format!("{}.migration-v1.json", journal_path.display()))), 0o600);

    std::fs::remove_file(format!("{}.migration-v1.json", journal_path.display())).unwrap();
    let reopened = PiCompactionSessionStore::new(&root, clock(), ids()).open_chat("chat-v3-open").await.unwrap();
    let context = reopened.build_context().await.unwrap();
    assert!(aiden_json::to_string(&aiden_json::to_value(&context.messages).unwrap()).contains("Inspect the image"));
    assert_eq!(mode_of(Path::new(&format!("{}.migration-v1.json", journal_path.display()))), 0o600);
}

/// ts: a corrupt legacy duplicate is quarantined when valid v4 history exists
#[tokio::test]
async fn a_corrupt_legacy_duplicate_is_quarantined_when_valid_v4_history_exists() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    std::fs::create_dir_all(&root).unwrap();
    let current_store = PiCompactionSessionStore::new(&root, clock(), ids());
    let current = current_store.open_chat("chat-v3-duplicate").await.unwrap();
    current.append_message(&user("valid current history", 10.0)).await.unwrap();

    let legacy_directory = root.join("--corrupt-legacy--");
    std::fs::create_dir_all(&legacy_directory).unwrap();
    let corrupt_path = legacy_directory.join("duplicate.jsonl");
    write_private(
        &corrupt_path,
        &format!(
            "{}\n{}\n",
            v3_header("chat-v3-duplicate", &root),
            aiden_json::to_string(&json!({
                "type": "message", "id": "broken", "parentId": "missing",
                "timestamp": "2026-08-31T12:00:01.000Z",
                "message": { "role": "user", "content": "broken", "timestamp": 1 },
            }))
        ),
    );

    let reopened = PiCompactionSessionStore::new(&root, clock(), ids()).open_chat("chat-v3-duplicate").await.unwrap();
    let context = reopened.build_context().await.unwrap();
    assert!(aiden_json::to_string(&aiden_json::to_value(&context.messages).unwrap()).contains("valid current history"));
    assert!(!corrupt_path.exists());
}

// ---- committed failed turns and retry reconciliation ----

fn coordinator_model() -> aiden_pi_ai::Model {
    aiden_pi_ai::faux::faux_model()
}

fn coordinator_assistant(
    model: &aiden_pi_ai::Model,
    stop: &str,
    error: Option<&str>,
    text: &str,
    timestamp: f64,
) -> aiden_pi_ai::AssistantMessage {
    let mut value = json!({
        "role": "assistant",
        "content": [{ "type": "text", "text": text }],
        "api": model.api,
        "provider": model.provider,
        "model": model.id,
        "usage": { "input": 950, "output": 20, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 970,
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } },
        "stopReason": stop,
        "timestamp": timestamp,
    });
    if let Some(error) = error {
        value.as_object_mut().unwrap().insert("errorMessage", Value::from(error));
    }
    aiden_json::from_value(value).unwrap()
}

fn coordinator_for(session: Arc<dyn SessionPort>, model: aiden_pi_ai::Model, retry: ProviderRetry) -> Coordinator {
    coordinator_with_settings(
        session,
        model,
        retry,
        CompactionSettings { enabled: false, reserve_tokens: 16_384.0, keep_recent_tokens: 20_000.0 },
    )
}

fn coordinator_with_settings(
    session: Arc<dyn SessionPort>,
    model: aiden_pi_ai::Model,
    retry: ProviderRetry,
    settings: CompactionSettings,
) -> Coordinator {
    Coordinator::new(CoordinatorOptions {
        session,
        runtime: Arc::new(aiden_agent_testkit::FauxModel::with_model(model.clone(), Vec::new())),
        model,
        thinking_level: Some("off".to_owned()),
        settings,
        provider_retry: retry,
        clock: clock(),
        ids: ids(),
        on_event: None,
    })
    .unwrap()
}

async fn open_transactions(session: &dyn SessionPort) -> Vec<String> {
    let mut open = std::collections::BTreeSet::new();
    for entry in session.branch().await.unwrap() {
        let EntryKind::Custom { custom_type, data } = &entry.kind else { continue };
        if custom_type != PI_TRANSACTION_MARKER {
            continue;
        }
        let Some(transaction) = data.get("transactionId").and_then(Value::as_str) else { continue };
        match data.get("phase").and_then(Value::as_str) {
            Some("begin") => {
                open.insert(transaction.to_owned());
            }
            Some("commit") => {
                open.remove(transaction);
            }
            _ => {}
        }
    }
    open.into_iter().collect()
}

fn protocol_model(model: &aiden_pi_ai::Model) -> PiModelRef {
    PiModelRef { id: model.id.clone(), api: model.api.clone(), provider: model.provider.clone() }
}

/// ts: repairing a committed failed turn preserves the outer visible transaction
#[tokio::test]
async fn repairing_a_committed_failed_turn_preserves_the_outer_visible_transaction() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("sessions");
    let store = open_store(&root);
    let session = store.open_chat("chat-repair-visible").await.unwrap();
    let model = coordinator_model();

    let mut failed_lease = begin_pi_visible_turn_lease(session.as_ref(), None).await;
    append_pi_messages(session.as_ref(), &[user("failed request", 10.0)], None).await.unwrap();
    let failed = coordinator_assistant(&model, "aborted", None, "partial", 20.0);
    append_pi_messages(session.as_ref(), &[AgentMessage::Assistant(failed)], None).await.unwrap();
    failed_lease.commit("visible-failed-assistant", false).await.unwrap();

    let coordinator = coordinator_for(session.clone(), model.clone(), ProviderRetry::default());
    let repaired = CompactionPort::prepare_for_prompt(&coordinator, &[]).await.unwrap();
    assert!(repaired.error_message.is_none());
    assert_eq!(roles(&session.build_context().await.unwrap()), vec!["user", "assistant"]);
    assert_eq!(open_transactions(session.as_ref()).await, Vec::<String>::new());

    let mut successful_lease = begin_pi_visible_turn_lease(session.as_ref(), None).await;
    append_pi_messages(session.as_ref(), &[user("next request", 30.0)], None).await.unwrap();
    append_pi_messages(
        session.as_ref(),
        &[AgentMessage::Assistant(coordinator_assistant(&model, "stop", None, "next answer", 40.0))],
        None,
    )
    .await
    .unwrap();
    successful_lease.commit("visible-next-assistant", false).await.unwrap();

    let reopened = PiCompactionSessionStore::new(&root, clock(), ids()).open_chat("chat-repair-visible").await.unwrap();
    let context = reopened.build_context().await.unwrap();
    assert_eq!(roles(&context), vec!["user", "assistant", "user", "assistant"]);
    assert!(aiden_json::to_string(&aiden_json::to_value(&context.messages).unwrap()).contains("next answer"));
}

/// ts: failed outer-transaction repair restores the original committed leaf
#[tokio::test]
async fn failed_outer_transaction_repair_restores_the_original_committed_leaf() {
    let inner = memory_session("failed-outer-repair");
    let session = Arc::new(Failing::new(inner));
    let model = coordinator_model();
    let mut lease = begin_pi_visible_turn_lease(session.as_ref(), None).await;
    append_pi_messages(session.as_ref(), &[user("failed request", 10.0)], None).await.unwrap();
    let failed = coordinator_assistant(&model, "aborted", None, "durable partial", 20.0);
    append_pi_messages(session.as_ref(), &[AgentMessage::Assistant(failed)], None).await.unwrap();
    lease.commit("visible-failed", false).await.unwrap();

    session.fail_commit.store(true, Ordering::SeqCst);
    let coordinator = coordinator_for(session.clone(), model, ProviderRetry::default());
    let result = CompactionPort::prepare_for_prompt(&coordinator, &[]).await;
    session.fail_commit.store(false, Ordering::SeqCst);
    assert!(result.unwrap().failure_code.is_none());
    assert_eq!(roles(&session.build_context().await.unwrap()), vec!["user", "assistant"]);
    assert_eq!(open_transactions(session.as_ref()).await, Vec::<String>::new());
}

/// ts: retry exhaustion reconciles a visible partial before persisting its marker
#[tokio::test]
async fn retry_exhaustion_reconciles_a_visible_partial_before_persisting_its_marker() {
    let session = memory_session("retry-visible-reconcile");
    let model = coordinator_model();
    let coordinator = coordinator_with_settings(
        session.clone(),
        model.clone(),
        ProviderRetry { enabled: true, max_retries: 1, base_delay_ms: 0.0 },
        CompactionSettings { enabled: true, reserve_tokens: 16_384.0, keep_recent_tokens: 20_000.0 },
    );
    CompactionPort::begin_prompt(&coordinator);
    let mut lease = begin_pi_visible_turn_lease(session.as_ref(), None).await;
    append_pi_messages(session.as_ref(), &[user("retry request", 10.0)], None).await.unwrap();

    let first = coordinator_assistant(&model, "error", Some("503 first failure"), "first partial", 20.0);
    append_pi_messages(session.as_ref(), &[AgentMessage::Assistant(first.clone())], None).await.unwrap();
    assert!(CompactionPort::check(&coordinator, &first, &[]).await.unwrap().should_retry);

    let second = coordinator_assistant(&model, "error", Some("503 second failure"), "visible partial", 30.0);
    append_pi_messages(session.as_ref(), &[AgentMessage::Assistant(second.clone())], None).await.unwrap();
    let exhausted = CompactionPort::check(&coordinator, &second, &[]).await.unwrap();
    assert_eq!(exhausted.failure_code, Some(CompactionFailure::RetryExhausted));
    assert_eq!(roles(&session.build_context().await.unwrap()), vec!["user", "assistant", "assistant"]);

    let visible: aiden_protocol::ChatMessage = aiden_json::from_value(json!({
        "id": "visible-retry-exhausted",
        "role": "assistant",
        "content": "visible partial",
        "createdAt": 40,
    }))
    .unwrap();
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        std::slice::from_ref(&visible),
        &protocol_model(&model),
        &no_overrides(),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();
    lease.commit(visible.id.as_str(), true).await.unwrap();
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &[visible],
        &protocol_model(&model),
        &no_overrides(),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();

    let context = session.build_context().await.unwrap();
    assert_eq!(roles(&context), vec!["user", "assistant", "assistant"]);
    assert!(aiden_json::to_string(&aiden_json::to_value(&context.messages).unwrap()).contains("visible partial"));
    assert_eq!(context.messages.len(), 3);
}

// ---------------------------------------------------------------------------------------------
// Skills projection (`projectVisibleHistoryWithoutSkills`): v0.2 skills cases.
// ---------------------------------------------------------------------------------------------

fn structured_summary(label: &str) -> String {
    format!(
        "## Goal\n{label}\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- [x] preserved state\n\n### In Progress\n- [ ] continue\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve continuity\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- {label}"
    )
}

fn skill_tool_result(tool_call_id: &str, text: &str, at: f64) -> aiden_agent_core::AgentMessage {
    aiden_agent_core::AgentMessage::ToolResult(aiden_agent_core::AgentToolResultMessage {
        tool_call_id: tool_call_id.to_owned(),
        tool_name: "skill_review".to_owned(),
        content: vec![aiden_pi_ai::Content::text(text)],
        details: None,
        usage: None,
        is_error: false,
        duration_ms: None,
        timestamp: at,
    })
}

fn skill_overrides(id: &str, content: &str) -> std::collections::BTreeMap<String, JsString> {
    std::collections::BTreeMap::from([(id.to_owned(), JsString::from(content))])
}

fn json_of<T: serde::Serialize>(value: &T) -> String {
    aiden_json::to_string(&aiden_json::to_value(value).unwrap())
}

fn json_of_messages(messages: &[aiden_agent_core::AgentMessage]) -> String {
    aiden_json::to_string(&aiden_json::to_value(messages).unwrap())
}

/// ts: disabled skills project visible history without old expanded inputs, results, or compactions
#[tokio::test]
async fn disabled_skills_project_visible_history_without_old_expanded_inputs_results_or_compactions() {
    let session = memory_session("compaction-test");
    let visible = vec![
        chat("skill-user", "user", "Review this code", 10.0),
        chat("skill-answer", "assistant", "The code looks sound", 20.0),
    ];
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &visible,
        &model(),
        &skill_overrides("skill-user", "HIDDEN_SKILL_INSTRUCTIONS Review this code"),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();
    session
        .append_message(&aiden_agent_core::AgentMessage::Assistant(aiden_agent_testkit::tool_reply(&[(
            "skill-call",
            "skill_review",
            json!({}),
        )])))
        .await
        .unwrap();
    session.append_message(&skill_tool_result("skill-call", "HIDDEN_SKILL_RESULT", 30.0)).await.unwrap();
    session
        .append_compaction(CompactionAppend {
            id: "old-compaction".to_owned(),
            summary: "HIDDEN_SKILL_SUMMARY".to_owned(),
            retained_tail: Vec::new(),
            tokens_before: 100.0,
            details: None,
            usage: None,
        })
        .await
        .unwrap();
    let durable_before = json_of(&session.entries().await.unwrap());
    let projected = project_visible_history_without_skills(session.clone(), &visible, &model()).await.unwrap();
    let mut views = vec![json_of(&projected.build_context().await.unwrap().messages)];
    views.push(json_of(&projected.branch().await.unwrap()));
    views.push(json_of(&projected.entries().await.unwrap()));
    for text in views {
        assert!(!text.contains("HIDDEN_SKILL"), "{text}");
        assert!(text.contains("Review this code"));
        assert!(text.contains("The code looks sound"));
    }
    assert_eq!(
        json_of(&session.entries().await.unwrap()),
        durable_before,
        "visible projection never deletes or rewrites durable history"
    );

    projected
        .append_message(&aiden_agent_core::AgentMessage::Assistant(aiden_agent_testkit::tool_reply(&[(
            "normal-call",
            "read_file",
            json!({}),
        )])))
        .await
        .unwrap();
    projected
        .append_message(&aiden_agent_core::AgentMessage::ToolResult(aiden_agent_core::AgentToolResultMessage {
            tool_call_id: "normal-call".to_owned(),
            tool_name: "read_file".to_owned(),
            content: vec![aiden_pi_ai::Content::text("CURRENT_TOOL_RESULT")],
            details: None,
            usage: None,
            is_error: false,
            duration_ms: None,
            timestamp: 40.0,
        }))
        .await
        .unwrap();
    let context = json_of_messages(&projected.build_context().await.unwrap().messages);
    assert!(!context.contains("HIDDEN_SKILL"), "{context}");
    assert!(context.contains("normal-call"));
    assert!(context.contains("CURRENT_TOOL_RESULT"));
    projected
        .append_compaction(CompactionAppend {
            id: "new-compaction".to_owned(),
            summary: "CLEAN_CURRENT_SUMMARY".to_owned(),
            retained_tail: Vec::new(),
            tokens_before: 100.0,
            details: None,
            usage: None,
        })
        .await
        .unwrap();
    assert!(json_of_messages(&projected.build_context().await.unwrap().messages).contains("CLEAN_CURRENT_SUMMARY"));
    assert!(!json_of_messages(&projected.build_context().await.unwrap().messages).contains("HIDDEN_SKILL"));
    assert!(json_of(&session.entries().await.unwrap()).contains("HIDDEN_SKILL_INSTRUCTIONS"));
}

/// rust-only: `entry.seq > cutoff` with a cutoff of -1 (pi-compaction-session-store.ts:868, 981): with Skills
/// off, the first prompt of a chat without a journal reaches the model.
#[tokio::test]
async fn with_skills_off_the_first_prompt_of_an_empty_journal_is_in_the_context() {
    let session = memory_session("compaction-test");
    let before = vec![chat("u1", "user", "Read this", 10.0)];
    let turn = project_visible_history_without_skills(session.clone(), &before, &model()).await.unwrap();
    let sent = vec![chat("u1", "user", "Read this", 10.0), chat("u2", "user", "What does it say?", 20.0)];
    session.append_message(&user("What does it say?", 20.0)).await.unwrap();
    let context = turn.build_context().await.unwrap().messages;
    assert_eq!(context.len(), sent.len(), "{}", json_of_messages(&context));
    assert!(json_of_messages(&context[1..]).contains("What does it say?"));
}

/// ts: with skills off, the design canvas notes a turn journaled are in the next turn's context, so unchanged counts add nothing
#[tokio::test]
async fn with_skills_off_the_design_canvas_notes_a_turn_journaled_are_in_the_next_turns_context_so_unchanged_counts_add_nothing()
 {
    use aiden_agent_runtime::{
        WrittenPageReport, canvas_status_notes_in, design_inspect_notes_in, with_design_inspect_note,
        with_journaled_canvas_status_note,
    };

    let session = memory_session("compaction-test");
    let first = vec![chat("u1", "user", "Sketch a pricing page", 10.0)];
    sync_chat_messages_to_pi_session(session.as_ref(), &first, &model(), &no_overrides(), &empty(), &no_preceding())
        .await
        .unwrap();
    let turn_one = project_visible_history_without_skills(session.clone(), &first, &model()).await.unwrap();
    let mut warnings: Vec<String> = Vec::new();
    let line = "The canvas has 2 frames, 0 open comments.";
    let turn_one_ctx = turn_one.build_context().await.unwrap().messages;
    let sent_first = with_journaled_canvas_status_note(&turn_one, &turn_one_ctx, line, 11.0, |error| {
        warnings.push(error.0.clone());
    })
    .await;
    assert_eq!(canvas_status_notes_in(&sent_first), vec![format!("Design canvas when this was noted: {line}")]);

    // The reply, an old skill tool call, and the next request.
    session
        .append_message(&aiden_agent_core::AgentMessage::Assistant(aiden_agent_testkit::tool_reply(&[(
            "skill-call",
            "skill_review",
            json!({}),
        )])))
        .await
        .unwrap();
    session.append_message(&skill_tool_result("skill-call", "HIDDEN_SKILL_RESULT", 12.0)).await.unwrap();

    // Mid-reply, the report on a page the turn wrote is journaled as it is sent.
    let inspect_notes = with_design_inspect_note(
        &[],
        &[WrittenPageReport {
            path: "design/pricing.html".to_owned(),
            frame_id: None,
            findings: vec!["line 4 of design/pricing.html: ReferenceError: x is not defined".to_owned()],
        }],
        13.0,
    );
    let inspect_note = inspect_notes.into_iter().next().expect("inspect note");
    session.append_message(&inspect_note).await.unwrap();

    let second = vec![
        chat("u1", "user", "Sketch a pricing page", 10.0),
        chat("a1", "assistant", "Here is the layout", 20.0),
        chat("u2", "user", "Tighten it", 30.0),
    ];
    sync_chat_messages_to_pi_session(session.as_ref(), &second, &model(), &no_overrides(), &empty(), &no_preceding())
        .await
        .unwrap();

    let turn_two = project_visible_history_without_skills(session.clone(), &second, &model()).await.unwrap();
    let context = turn_two.build_context().await.unwrap().messages;
    assert!(!json_of_messages(&context).contains("HIDDEN_SKILL"));
    // The note sits where the first turn sent it, so that request's prefix holds.
    assert_eq!(&context[..sent_first.len()], sent_first.as_slice());
    let projected_inspect = design_inspect_notes_in(&context);
    assert_eq!(projected_inspect, vec![inspect_note], "the page report stays in the history the next turn sends");
    let sent_second = with_journaled_canvas_status_note(&turn_two, &context, line, 31.0, |error| {
        warnings.push(error.0.clone());
    })
    .await;
    assert_eq!(sent_second.len(), context.len(), "unchanged counts add no note");
    let changed = with_journaled_canvas_status_note(
        &turn_two,
        &context,
        "The canvas has 3 frames, 0 open comments.",
        32.0,
        |error| warnings.push(error.0.clone()),
    )
    .await;
    assert_eq!(canvas_status_notes_in(&changed).len(), 2);
    assert!(warnings.is_empty());
}

/// ts: with skills off, the on-demand tools a turn declared are still recorded for the next turn, and a newer record wins
#[tokio::test]
async fn with_skills_off_the_on_demand_tools_a_turn_declared_are_still_recorded_for_the_next_turn_and_a_newer_record_wins()
 {
    let session = memory_session("compaction-test");
    let first = vec![chat("u1", "user", "/visualize the funnel", 10.0)];
    sync_chat_messages_to_pi_session(session.as_ref(), &first, &model(), &no_overrides(), &empty(), &no_preceding())
        .await
        .unwrap();
    let turn_one = project_visible_history_without_skills(session.clone(), &first, &model()).await.unwrap();
    assert_eq!(
        on_demand_declared_of_branch(&turn_one.branch().await.unwrap()),
        Vec::<String>::new(),
        "a chat with no record carries none"
    );
    // A /visualize turn preloads render_artifact and never calls it; the run records what it declared.
    turn_one
        .append_custom_entry(ON_DEMAND_DECLARED_ENTRY, json!({ "names": ["render_ui", "render_artifact"] }))
        .await
        .unwrap();
    session
        .append_message(&aiden_agent_core::AgentMessage::Assistant(aiden_agent_testkit::tool_reply(&[(
            "skill-call",
            "skill_review",
            json!({}),
        )])))
        .await
        .unwrap();
    session.append_message(&skill_tool_result("skill-call", "HIDDEN_SKILL_RESULT", 12.0)).await.unwrap();
    let second = vec![
        chat("u1", "user", "/visualize the funnel", 10.0),
        chat("a1", "assistant", "Here is the funnel", 20.0),
        chat("u2", "user", "Thanks", 30.0),
    ];
    sync_chat_messages_to_pi_session(session.as_ref(), &second, &model(), &no_overrides(), &empty(), &no_preceding())
        .await
        .unwrap();

    let turn_two = project_visible_history_without_skills(session.clone(), &second, &model()).await.unwrap();
    assert_eq!(
        on_demand_declared_of_branch(&turn_two.branch().await.unwrap()),
        vec!["render_ui", "render_artifact"],
        "the next turn reads the list the last one declared"
    );
    let context = json_of_messages(&turn_two.build_context().await.unwrap().messages);
    assert!(!context.contains("HIDDEN_SKILL"), "{context}");
    assert!(!context.contains("render_artifact"), "the record is never model context");
    // A turn that declares a different list journals a new record, and the turn after reads that one.
    turn_two.append_custom_entry(ON_DEMAND_DECLARED_ENTRY, json!({ "names": ["render_ui"] })).await.unwrap();
    assert_eq!(on_demand_declared_of_branch(&turn_two.branch().await.unwrap()), vec!["render_ui"]);
    let turn_three = project_visible_history_without_skills(session.clone(), &second, &model()).await.unwrap();
    assert_eq!(on_demand_declared_of_branch(&turn_three.branch().await.unwrap()), vec!["render_ui"]);
}

/// ts: skill-free visible context compacts and reopens through the real JSONL repository
#[tokio::test]
async fn skill_free_visible_context_compacts_and_reopens_through_the_real_jsonl_repository() {
    let root = TempRoot::new();
    let fixture = aiden_pi_ai::Model { context_window: 1_000.0, max_tokens: 200.0, ..aiden_pi_ai::faux::faux_model() };
    let faux = aiden_agent_testkit::FauxModel::with_model(fixture.clone(), Vec::new());
    faux.set_summaries(vec![aiden_agent_testkit::reply(
        &structured_summary("CLEAN_SKILL_FREE_CHECKPOINT"),
        aiden_pi_ai::StopReason::Stop,
    )]);
    let store = PiCompactionSessionStore::new(root.path(), clock(), ids());
    let session = store.open_chat("skill-free-persistent").await.unwrap();
    let messages = vec![
        chat("visible-one", "user", &format!("Visible user request {}", "x".repeat(2_000)), 10.0),
        chat("visible-two", "assistant", &format!("Visible response {}", "y".repeat(1_000)), 20.0),
        chat("visible-three", "user", "Continue with the next part", 30.0),
        chat("visible-four", "assistant", "Current answer", 40.0),
    ];
    sync_chat_messages_to_pi_session(
        session.as_ref(),
        &messages,
        &model(),
        &skill_overrides("visible-one", "HIDDEN_SKILL_EXPANSION"),
        &empty(),
        &no_preceding(),
    )
    .await
    .unwrap();
    let projected =
        Arc::new(project_visible_history_without_skills(session.clone(), &messages, &model()).await.unwrap());
    let coordinator = Coordinator::new(CoordinatorOptions {
        session: projected.clone(),
        runtime: Arc::new(faux.clone()),
        model: fixture,
        thinking_level: Some("off".to_owned()),
        settings: CompactionSettings { enabled: true, reserve_tokens: 100.0, keep_recent_tokens: 100.0 },
        provider_retry: ProviderRetry::default(),
        clock: clock(),
        // The store owns the 1/1 sequence; the checkpoint ids must not collide with it.
        ids: Arc::new(aiden_core::SequentialIds::new(10_000, 1)),
        on_event: None,
    })
    .unwrap();
    let result = coordinator.compact_now(None).await.unwrap();
    assert!(result.compacted, "{:?}", result.error_message);
    let compaction_request =
        json_of(&faux.completions().iter().map(|request| request.messages.clone()).collect::<Vec<_>>());
    assert!(!compaction_request.contains("HIDDEN_SKILL"), "{compaction_request}");
    assert!(compaction_request.contains("Visible user request"));
    let expected = projected.build_context().await.unwrap().messages;
    let reopened =
        PiCompactionSessionStore::new(root.path(), clock(), ids()).open_chat("skill-free-persistent").await.unwrap();
    assert_eq!(reopened.build_context().await.unwrap().messages, expected);
    assert!(
        json_of(&reopened.entries().await.unwrap()).contains("HIDDEN_SKILL_EXPANSION"),
        "rich history is still durable when the user re-enables skills"
    );
    assert!(!json_of_messages(&reopened.build_context().await.unwrap().messages).contains("HIDDEN_SKILL"));
}

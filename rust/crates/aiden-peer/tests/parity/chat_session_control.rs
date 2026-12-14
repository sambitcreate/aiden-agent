//! port-of: renderer/lib/hosts/chat-session-control.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aiden_composer_core::ask_user_question::AskUserQuestionResponse;
use aiden_peer::hosts::chat_intent_ledger::{ChatIntentKind, ChatIntentLedger, ChatIntentPersistence};
use aiden_peer::hosts::chat_session_control::{ChatSendExtras, ChatSessionControl, ChatSessionRef};
use aiden_peer::hosts::host_chat_adapter::{
    ChatRunInputAdmissionResult, ChatRunInputMode, HostAvailability, HostChatAdapter, HostChatApprovalInput,
    HostChatApprovalResult, HostChatAttachmentUpload, HostChatCancelInput, HostChatCapability, HostChatControlError,
    HostChatError, HostChatForkInput, HostChatInput, HostChatObserver, HostChatQuestionInput, HostChatQuestionResult,
    HostChatRenameInput, HostChatResult, HostChatSendInput, HostChatStatus, HostChatTurnReceipt, HostChatWindowRequest,
    HostForkedChat, HostStagedAttachment, HostTurnModel, SavedChatIntent, Unsubscribe,
};
use aiden_peer::hosts::remote_chat_mapper::RemoteMessagesWindow;
use aiden_peer::intent_store::{BoundIntent, PeerIdentityLookup, PeerIntentStorage, PeerIntentStore};
use aiden_peer::types::PeerBlockedReason;
use aiden_slash::catalog::SkillInvocationV1;
use async_trait::async_trait;
use tokio::sync::Notify;

fn all_caps() -> BTreeSet<HostChatCapability> {
    BTreeSet::from([
        HostChatCapability::Send,
        HostChatCapability::Cancel,
        HostChatCapability::RespondApproval,
        HostChatCapability::AnswerQuestion,
        HostChatCapability::Steer,
        HostChatCapability::Rename,
        HostChatCapability::Remove,
        HostChatCapability::Attach,
        HostChatCapability::Skills,
    ])
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedTurn {
    chat_id: String,
    text: String,
    attachment_ids: Option<Vec<String>>,
    skill: Option<String>,
}

struct FakeHostInner {
    current: HostChatStatus,
    granted: BTreeSet<HostChatCapability>,
    turns: BTreeMap<String, RecordedTurn>,
    turn_order: Vec<String>,
    staged: BTreeMap<String, (String, String)>,
    calls: Vec<String>,
    send_bodies: Vec<HostChatSendInput>,
    input_bodies: Vec<HostChatInput>,
    lose_next_ack: bool,
    refuse_next_send: bool,
    lose_next_input_ack: bool,
    drop_next_send: bool,
    lost_uploads: BTreeSet<usize>,
    upload_gate: Option<Arc<Notify>>,
    upload_limit: usize,
    uploads: usize,
    approval_result: HostChatApprovalResult,
    approval_gate: Option<Arc<Notify>>,
    fork_keys: Vec<String>,
    lose_next_fork: bool,
    listeners: Vec<(u64, Arc<dyn Fn(HostChatStatus) + Send + Sync>)>,
    next_listener_id: u64,
}

struct FakeHost {
    host_id: String,
    inner: Mutex<FakeHostInner>,
}

impl FakeHost {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            host_id: "host-b".to_owned(),
            inner: Mutex::new(FakeHostInner {
                current: HostChatStatus { availability: HostAvailability::Online, blocked_reason: None, generation: 1 },
                granted: all_caps(),
                turns: BTreeMap::new(),
                turn_order: Vec::new(),
                staged: BTreeMap::new(),
                calls: Vec::new(),
                send_bodies: Vec::new(),
                input_bodies: Vec::new(),
                lose_next_ack: false,
                refuse_next_send: false,
                lose_next_input_ack: false,
                drop_next_send: false,
                lost_uploads: BTreeSet::new(),
                upload_gate: None,
                upload_limit: usize::MAX,
                uploads: 0,
                approval_result: HostChatApprovalResult::Applied,
                approval_gate: None,
                fork_keys: Vec::new(),
                lose_next_fork: false,
                listeners: Vec::new(),
                next_listener_id: 1,
            }),
        })
    }

    fn set_status(&self, status: HostChatStatus) {
        let listeners = {
            let mut st = self.inner.lock().unwrap();
            st.current = status.clone();
            st.listeners.iter().map(|(_, f)| Arc::clone(f)).collect::<Vec<_>>()
        };
        for l in listeners {
            l(status.clone());
        }
    }
}

#[async_trait]
impl HostChatAdapter for FakeHost {
    fn host_id(&self) -> &str {
        &self.host_id
    }

    fn capabilities(&self) -> BTreeSet<HostChatCapability> {
        self.inner.lock().unwrap().granted.clone()
    }

    async fn ready(&self) {}

    fn status(&self) -> HostChatStatus {
        self.inner.lock().unwrap().current.clone()
    }

    fn on_status(&self, listener: Arc<dyn Fn(HostChatStatus) + Send + Sync>) -> Unsubscribe {
        let id = {
            let mut st = self.inner.lock().unwrap();
            let id = st.next_listener_id;
            st.next_listener_id += 1;
            st.listeners.push((id, listener));
            id
        };
        Box::new(move || {
            let _ = id;
        })
    }

    fn on_chat_changed(&self, _listener: Arc<dyn Fn(String) + Send + Sync>) -> Unsubscribe {
        Box::new(|| {})
    }

    async fn get_messages_window(
        &self,
        _chat_id: &str,
        _request: HostChatWindowRequest,
    ) -> HostChatResult<RemoteMessagesWindow> {
        Err(HostChatError {
            code: "unused".into(),
            message: "unused".into(),
            status: None,
            remote_code: None,
            retryable: None,
        })
    }

    fn observe(&self, _chat_id: &str, _observer: Arc<dyn HostChatObserver>) -> Unsubscribe {
        Box::new(|| {})
    }

    async fn mark_read(&self, _chat_id: &str, _through_message_id: Option<&str>) -> HostChatResult<()> {
        Ok(())
    }

    fn supports_upload_attachment(&self) -> bool {
        true
    }

    async fn upload_attachment(
        &self,
        chat_id: &str,
        upload: HostChatAttachmentUpload,
    ) -> Option<Result<HostStagedAttachment, HostChatControlError>> {
        let gate = self.inner.lock().unwrap().upload_gate.clone();
        if let Some(g) = gate {
            g.notified().await;
        }
        let mut st = self.inner.lock().unwrap();
        let staged_for_chat = st.staged.values().filter(|(c, _)| c == chat_id).count();
        if staged_for_chat >= st.upload_limit {
            return Some(Err(HostChatControlError::new("rate_limited", "Too many unused attachments.")));
        }
        st.uploads += 1;
        let idx = st.uploads;
        let id = format!("att-{idx}");
        let name = upload.name().to_owned();
        st.calls.push(format!("upload:{chat_id}:{name}"));
        st.staged.insert(id.clone(), (chat_id.to_owned(), name.clone()));
        if st.lost_uploads.contains(&idx) {
            return Some(Err(HostChatControlError::new("outcome_unknown", "lost")));
        }
        Some(Ok(HostStagedAttachment { id, name, size: 1 }))
    }

    async fn remove_attachment(&self, chat_id: &str, attachment_id: &str) -> Result<(), HostChatControlError> {
        let mut st = self.inner.lock().unwrap();
        st.calls.push(format!("release:{chat_id}:{attachment_id}"));
        st.staged.remove(attachment_id);
        Ok(())
    }

    async fn send(&self, chat_id: &str, input: HostChatSendInput) -> Result<HostChatTurnReceipt, HostChatControlError> {
        let mut st = self.inner.lock().unwrap();
        st.calls.push(format!("send:{chat_id}"));
        st.send_bodies.push(input.clone());
        if st.drop_next_send {
            st.drop_next_send = false;
            return Err(HostChatControlError::new("outcome_unknown", "lost"));
        }
        if st.refuse_next_send {
            st.refuse_next_send = false;
            return Err(HostChatControlError::new("busy", "A turn is already running."));
        }
        if !st.turns.contains_key(&input.idempotency_key) {
            st.turn_order.push(input.idempotency_key.clone());
            st.turns.insert(
                input.idempotency_key.clone(),
                RecordedTurn {
                    chat_id: chat_id.to_owned(),
                    text: input.text.clone(),
                    attachment_ids: input.attachment_ids.clone(),
                    skill: input.skill.as_ref().map(|s| s.display_name.clone()),
                },
            );
            if let Some(ids) = &input.attachment_ids {
                for id in ids {
                    st.staged.remove(id);
                }
            }
        }
        let pos = st.turn_order.iter().position(|k| k == &input.idempotency_key).unwrap_or(0) + 1;
        let turn_id = format!("turn-{pos}");
        if st.lose_next_ack {
            st.lose_next_ack = false;
            return Err(HostChatControlError::new("outcome_unknown", "lost"));
        }
        Ok(HostChatTurnReceipt { stream_id: format!("run-{turn_id}"), turn_id })
    }

    async fn cancel(&self, chat_id: &str, input: HostChatCancelInput) -> Result<bool, HostChatControlError> {
        self.inner.lock().unwrap().calls.push(format!("cancel:{chat_id}:{}", input.run_id));
        Ok(true)
    }

    async fn respond_approval(
        &self,
        chat_id: &str,
        input: HostChatApprovalInput,
    ) -> Result<HostChatApprovalResult, HostChatControlError> {
        let gate = {
            let mut st = self.inner.lock().unwrap();
            st.calls.push(format!("approval:{chat_id}:{}", input.approval_id));
            st.approval_gate.clone()
        };
        if let Some(g) = gate {
            g.notified().await;
        }
        Ok(self.inner.lock().unwrap().approval_result.clone())
    }

    async fn answer_question(
        &self,
        chat_id: &str,
        input: HostChatQuestionInput,
    ) -> Result<HostChatQuestionResult, HostChatControlError> {
        self.inner.lock().unwrap().calls.push(format!("question:{chat_id}:{}", input.prompt_id));
        Ok(HostChatQuestionResult { status: Some("elsewhere".to_owned()) })
    }

    async fn submit_input(
        &self,
        chat_id: &str,
        input: HostChatInput,
    ) -> Result<ChatRunInputAdmissionResult, HostChatControlError> {
        let mut st = self.inner.lock().unwrap();
        st.calls.push(format!("input:{chat_id}:{}:{}", input.run_id, input.mode.as_str()));
        st.input_bodies.push(input);
        if st.lose_next_input_ack {
            st.lose_next_input_ack = false;
            return Err(HostChatControlError::new("outcome_unknown", "lost"));
        }
        Ok(ChatRunInputAdmissionResult {
            admitted: true,
            committed: true,
            queue: None,
            reason: None,
            message_id: Some("m-steer".to_owned()),
        })
    }

    async fn rename(&self, chat_id: &str, _input: HostChatRenameInput) -> Result<(), HostChatControlError> {
        self.inner.lock().unwrap().calls.push(format!("rename:{chat_id}"));
        Ok(())
    }

    async fn remove(&self, chat_id: &str, _revision: Option<&str>) -> Result<(), HostChatControlError> {
        self.inner.lock().unwrap().calls.push(format!("remove:{chat_id}"));
        Ok(())
    }

    async fn fork(
        &self,
        _chat_id: &str,
        input: HostChatForkInput,
    ) -> Option<Result<HostForkedChat, HostChatControlError>> {
        let mut st = self.inner.lock().unwrap();
        st.fork_keys.push(input.idempotency_key.clone());
        if st.lose_next_fork {
            st.lose_next_fork = false;
            return Some(Err(HostChatControlError::new("outcome_unknown", "Lost response")));
        }
        Some(Ok(HostForkedChat {
            id: "fork_1".to_owned(),
            title: "Fork".to_owned(),
            forked_from: serde_json::json!({
                "chatId": "chat_1",
                "messageId": input.message_id,
                "position": input.position,
                "at": 1_000,
            }),
            prefill: None,
        }))
    }
}

fn session(host: Arc<FakeHost>, chat_id: &str) -> (Arc<FakeHost>, Arc<ChatSessionControl>, Unsubscribe) {
    let ledger = Arc::new(ChatIntentLedger::default());
    let control = ChatSessionControl::new(host.clone(), ChatSessionRef::new(&host.host_id, chat_id), ledger).unwrap();
    let detach = control.attach();
    (host, control, detach)
}

fn notes_upload() -> HostChatAttachmentUpload {
    HostChatAttachmentUpload::Text {
        name: "notes.md".into(),
        mime_type: "text/markdown".into(),
        text: "# Notes".into(),
    }
}

fn shot_upload() -> HostChatAttachmentUpload {
    HostChatAttachmentUpload::Image {
        name: "shot.png".into(),
        mime_type: "image/png".into(),
        data: "iVBORw0KGgo=".into(),
    }
}

struct MemIntentStorage {
    disk: Arc<Mutex<Vec<BoundIntent>>>,
    fail_save: Arc<Mutex<bool>>,
}

#[async_trait]
impl PeerIntentStorage for MemIntentStorage {
    async fn load(&self) -> Result<Vec<BoundIntent>, String> {
        Ok(self.disk.lock().unwrap().clone())
    }

    async fn save(&self, records: Vec<BoundIntent>) -> Result<(), String> {
        if *self.fail_save.lock().unwrap() {
            return Err("disk full".to_owned());
        }
        *self.disk.lock().unwrap() = records;
        Ok(())
    }
}

struct MemIdentity {
    identity: Arc<Mutex<String>>,
}

#[async_trait]
impl PeerIdentityLookup for MemIdentity {
    async fn identity(&self, _host_id: &str) -> Result<Option<String>, String> {
        Ok(Some(self.identity.lock().unwrap().clone()))
    }
}

struct StorePersistence {
    store: Arc<PeerIntentStore>,
}

#[async_trait]
impl ChatIntentPersistence for StorePersistence {
    async fn list(&self, host_id: &str, chat_id: &str) -> Result<Vec<SavedChatIntent>, String> {
        let rows = self.store.list(host_id, chat_id).await?;
        let mut out = Vec::new();
        for row in rows {
            let encoded = aiden_json::to_string(&row);
            let sv: serde_json::Value = serde_json::from_str(&encoded).map_err(|e| e.to_string())?;
            let saved = SavedChatIntent::from_json(&sv).ok_or_else(|| "invalid saved intent".to_owned())?;
            out.push(saved);
        }
        Ok(out)
    }

    async fn put(&self, intent: SavedChatIntent) -> Result<(), String> {
        let encoded = serde_json::to_string(&intent.to_json()).map_err(|e| e.to_string())?;
        let val = aiden_json::parse(&encoded).map_err(|e| e.to_string())?;
        self.store.put(&val).await
    }

    async fn remove(&self, host_id: &str, chat_id: &str, key: &str) -> Result<(), String> {
        self.store.remove(host_id, chat_id, key).await
    }
}

/// ts: a lost send acknowledgement is held for a same-key retry and never resent on its own
#[tokio::test]
async fn a_lost_send_acknowledgement_is_held_for_a_same_key_retry_and_never_resent_on_its_own() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.inner.lock().unwrap().lose_next_ack = true;
    let err = control.send("Ship it", ChatSendExtras::default()).await.unwrap_err();
    assert_eq!(err.code, "outcome_unknown");

    let unresolved = control.get_snapshot().unresolved.expect("unresolved");
    assert_eq!(unresolved.kind, ChatIntentKind::Send);
    assert_eq!(unresolved.text.as_deref(), Some("Ship it"));
    assert_eq!(host.inner.lock().unwrap().calls.len(), 1);

    let blocked = control.send("Another", ChatSendExtras::default()).await.unwrap_err();
    assert_eq!(blocked.code, "unresolved");

    control.retry_unresolved().await.unwrap();
    assert!(control.get_snapshot().unresolved.is_none());
    let st = host.inner.lock().unwrap();
    assert_eq!(st.calls.len(), 2);
    assert_eq!(
        st.turns.values().cloned().collect::<Vec<_>>(),
        vec![RecordedTurn { chat_id: "chat-1".into(), text: "Ship it".into(), attachment_ids: None, skill: None }]
    );
}

/// ts: a retry whose answer is lost again keeps the same key for the next try
#[tokio::test]
async fn a_retry_whose_answer_is_lost_again_keeps_the_same_key_for_the_next_try() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.inner.lock().unwrap().lose_next_ack = true;
    assert_eq!(control.send("Once", ChatSendExtras::default()).await.unwrap_err().code, "outcome_unknown");
    let key = control.get_snapshot().unresolved.unwrap().idempotency_key;

    host.inner.lock().unwrap().lose_next_ack = true;
    assert_eq!(control.retry_unresolved().await.unwrap_err().code, "outcome_unknown");
    let u = control.get_snapshot().unresolved.unwrap();
    assert_eq!(u.idempotency_key, key);
    assert!(!u.retrying);

    control.retry_unresolved().await.unwrap();
    assert_eq!(host.inner.lock().unwrap().turns.len(), 1);
}

/// ts: dismissing an unresolved send forgets it without contacting the host
#[tokio::test]
async fn dismissing_an_unresolved_send_forgets_it_without_contacting_the_host() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.inner.lock().unwrap().lose_next_ack = true;
    assert_eq!(control.send("Maybe", ChatSendExtras::default()).await.unwrap_err().code, "outcome_unknown");
    assert_eq!(control.dismiss_unresolved().await.and_then(|u| u.text).as_deref(), Some("Maybe"));
    assert!(control.get_snapshot().unresolved.is_none());
    assert_eq!(host.inner.lock().unwrap().calls.len(), 1);

    control.send("Fresh", ChatSendExtras::default()).await.unwrap();
    assert_eq!(host.inner.lock().unwrap().turns.len(), 2);
}

/// ts: an offline or blocked host refuses every mutation with a reason and queues nothing
#[tokio::test]
async fn an_offline_or_blocked_host_refuses_every_mutation_with_a_reason_and_queues_nothing() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.set_status(HostChatStatus { availability: HostAvailability::Offline, blocked_reason: None, generation: 2 });
    assert!(control.refusal(HostChatCapability::Send).unwrap_or_default().to_ascii_lowercase().contains("offline"));
    assert_eq!(control.send("Hello", ChatSendExtras::default()).await.unwrap_err().code, "host_unavailable");
    assert_eq!(control.cancel("run-1").await.unwrap_err().code, "host_unavailable");
    assert_eq!(
        control
            .respond_approval(HostChatApprovalInput {
                saved_intent: None,
                run_id: Some("run-1".into()),
                approval_id: "a1".into(),
                decision: "allow".into(),
                scope: None,
                form_fill_excluded_orders: None,
                source: None,
                idempotency_key: None,
            })
            .await
            .unwrap_err()
            .code,
        "host_unavailable"
    );

    host.set_status(HostChatStatus {
        availability: HostAvailability::Blocked,
        blocked_reason: Some(PeerBlockedReason::Auth),
        generation: 3,
    });
    assert_eq!(control.rename("Title", Some("rev-1".into())).await.unwrap_err().code, "host_unavailable");

    host.set_status(HostChatStatus { availability: HostAvailability::Online, blocked_reason: None, generation: 4 });
    assert_eq!(control.get_snapshot().status.generation, 4);
    assert!(host.inner.lock().unwrap().calls.is_empty());
}

/// ts: an action the host does not grant is refused instead of running on this Mac
#[tokio::test]
async fn an_action_the_host_does_not_grant_is_refused_instead_of_running_on_this_mac() {
    let host = FakeHost::new();
    host.inner.lock().unwrap().granted = BTreeSet::from([HostChatCapability::Send]);
    let (host, control, _detach) = session(host, "chat-1");
    assert!(control.refusal(HostChatCapability::RespondApproval).unwrap_or_default().contains("other computer"));
    assert_eq!(
        control
            .respond_approval(HostChatApprovalInput {
                saved_intent: None,
                run_id: Some("run-1".into()),
                approval_id: "a1".into(),
                decision: "deny".into(),
                scope: None,
                form_fill_excluded_orders: None,
                source: None,
                idempotency_key: None,
            })
            .await
            .unwrap_err()
            .code,
        "unsupported"
    );
    assert_eq!(
        control.submit_input("run-1", ChatRunInputMode::Steer, "left", None).await.unwrap_err().code,
        "unsupported"
    );
    assert!(host.inner.lock().unwrap().calls.is_empty());
}

/// ts: a lost approval race shows who answered first
#[tokio::test]
async fn a_lost_approval_race_shows_who_answered_first() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.inner.lock().unwrap().approval_result = HostChatApprovalResult::Elsewhere { decision: Some("deny".into()) };
    let res = control
        .respond_approval(HostChatApprovalInput {
            saved_intent: None,
            run_id: Some("run-1".into()),
            approval_id: "a1".into(),
            decision: "allow".into(),
            scope: None,
            form_fill_excluded_orders: None,
            source: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert_eq!(res, Some(HostChatApprovalResult::Elsewhere { decision: Some("deny".into()) }));
    let snap = control.get_snapshot();
    assert_eq!(
        snap.elsewhere.as_ref().map(|e| (e.kind.as_str(), e.id.as_str(), e.decision.as_deref())),
        Some(("approval", "a1", Some("deny")))
    );
    assert!(snap.deciding_approval_id.is_none());

    let q = control
        .answer_question(HostChatQuestionInput {
            source: None,
            saved_intent: None,
            run_id: Some("run-1".into()),
            prompt_id: "q1".into(),
            response: AskUserQuestionResponse {
                prompt_id: "q1".into(),
                cancelled: true,
                answers: vec![],
                timed_out: false,
            },
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert_eq!(q.and_then(|r| r.status).as_deref(), Some("elsewhere"));
    let snap2 = control.get_snapshot();
    assert_eq!(snap2.elsewhere.as_ref().map(|e| (e.kind.as_str(), e.id.as_str())), Some(("question", "q1")));
}

/// ts: only one approval decision is in flight at a time
#[tokio::test]
async fn only_one_approval_decision_is_in_flight_at_a_time() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    let gate = Arc::new(Notify::new());
    host.inner.lock().unwrap().approval_gate = Some(gate.clone());
    let c1 = control.clone();
    let first = tokio::spawn(async move {
        c1.respond_approval(HostChatApprovalInput {
            saved_intent: None,
            run_id: Some("run-1".into()),
            approval_id: "a1".into(),
            decision: "allow".into(),
            scope: None,
            form_fill_excluded_orders: None,
            source: None,
            idempotency_key: None,
        })
        .await
    });
    tokio::task::yield_now().await;
    assert_eq!(control.get_snapshot().deciding_approval_id.as_deref(), Some("a1"));
    let second = control
        .respond_approval(HostChatApprovalInput {
            saved_intent: None,
            run_id: Some("run-1".into()),
            approval_id: "a1".into(),
            decision: "deny".into(),
            scope: None,
            form_fill_excluded_orders: None,
            source: None,
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert!(second.is_none());
    gate.notify_waiters();
    assert_eq!(first.await.unwrap().unwrap(), Some(HostChatApprovalResult::Applied));
    assert_eq!(host.inner.lock().unwrap().calls, vec!["approval:chat-1:a1"]);
}

/// ts: switching chats never retargets in-flight work or lets it touch the new chat
#[tokio::test]
async fn switching_chats_never_retargets_in_flight_work_or_lets_it_touch_the_new_chat() {
    let host = FakeHost::new();
    let gate = Arc::new(Notify::new());
    host.inner.lock().unwrap().approval_gate = Some(gate.clone());
    host.inner.lock().unwrap().approval_result = HostChatApprovalResult::Elsewhere { decision: Some("deny".into()) };
    let (_, first, detach1) = session(host.clone(), "chat-1");
    let f1 = first.clone();
    let decision = tokio::spawn(async move {
        f1.respond_approval(HostChatApprovalInput {
            saved_intent: None,
            run_id: Some("run-1".into()),
            approval_id: "a1".into(),
            decision: "allow".into(),
            scope: None,
            form_fill_excluded_orders: None,
            source: None,
            idempotency_key: None,
        })
        .await
    });
    tokio::task::yield_now().await;

    detach1();
    let (_, second, _detach2) = session(host.clone(), "chat-2");
    assert!(second.get_snapshot().deciding_approval_id.is_none());

    gate.notify_waiters();
    let _ignored = decision.await.unwrap();
    assert_eq!(host.inner.lock().unwrap().calls, vec!["approval:chat-1:a1"]);
    assert!(second.get_snapshot().elsewhere.is_none());

    second.cancel("run-2").await.unwrap();
    assert_eq!(host.inner.lock().unwrap().calls.last().map(String::as_str), Some("cancel:chat-2:run-2"));
}

/// ts: a session refuses an adapter for another host
#[test]
fn a_session_refuses_an_adapter_for_another_host() {
    let host = FakeHost::new();
    let ledger = Arc::new(ChatIntentLedger::default());
    assert!(ChatSessionControl::new(host, ChatSessionRef::new("host-c", "chat-1"), ledger).is_err());
}

/// ts: attachments are staged on the chat's host and consumed by the turn they were sent with
#[tokio::test]
async fn attachments_are_staged_on_the_chats_host_and_consumed_by_the_turn_they_were_sent_with() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    let gate = Arc::new(Notify::new());
    host.inner.lock().unwrap().upload_gate = Some(gate.clone());
    let c1 = control.clone();
    let sent = tokio::spawn(async move {
        c1.send("Read these", ChatSendExtras { attachments: vec![notes_upload(), shot_upload()], ..Default::default() })
            .await
    });
    tokio::task::yield_now().await;
    assert!(control.get_snapshot().sending);
    host.inner.lock().unwrap().upload_gate = None;
    gate.notify_waiters();
    sent.await.unwrap().unwrap();
    assert!(!control.get_snapshot().sending);

    let st = host.inner.lock().unwrap();
    let turn = st.turns.values().next().unwrap();
    assert_eq!(turn.chat_id, "chat-1");
    assert_eq!(turn.text, "Read these");
    assert_eq!(turn.attachment_ids.as_deref(), Some(&["att-1".to_owned(), "att-2".to_owned()][..]));
    assert!(st.staged.is_empty());
    assert_eq!(st.calls, vec!["upload:chat-1:notes.md", "upload:chat-1:shot.png", "send:chat-1"]);
}

/// ts: a pane reopened while a send's files upload waits for that send instead of offering its text again
#[tokio::test]
async fn a_pane_reopened_while_a_sends_files_upload_waits_for_that_send_instead_of_offering_its_text_again() {
    let host = FakeHost::new();
    let ledger = Arc::new(ChatIntentLedger::default());
    let r = ChatSessionRef::new(&host.host_id, "chat-1");
    let gate = Arc::new(Notify::new());
    host.inner.lock().unwrap().upload_gate = Some(gate.clone());
    let earlier = ChatSessionControl::new(host.clone(), r.clone(), ledger.clone()).unwrap();
    let detach = earlier.attach();
    let e1 = earlier.clone();
    let sent = tokio::spawn(async move {
        e1.send("Read these", ChatSendExtras { attachments: vec![notes_upload()], ..Default::default() }).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    detach();

    let reopened = ChatSessionControl::new(host.clone(), r, ledger).unwrap();
    let _detach2 = reopened.attach();
    let settled = reopened.submissions_settled().expect("submissions_settled");
    assert!(reopened.get_snapshot().sending);

    host.inner.lock().unwrap().upload_gate = None;
    gate.notify_waiters();
    sent.await.unwrap().unwrap();
    settled.await;
    assert!(!reopened.get_snapshot().sending);
    assert_eq!(host.inner.lock().unwrap().turns.len(), 1);
}

/// ts: a lost upload releases the files already confirmed and sends nothing
#[tokio::test]
async fn a_lost_upload_releases_the_files_already_confirmed_and_sends_nothing() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.inner.lock().unwrap().lost_uploads.insert(2);
    let err = control
        .send("Read these", ChatSendExtras { attachments: vec![notes_upload(), shot_upload()], ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(err.code, "upload_failed");
    assert_eq!(err.retryable, Some(true));

    let st = host.inner.lock().unwrap();
    assert!(st.turns.is_empty());
    assert_eq!(st.staged.keys().cloned().collect::<Vec<_>>(), vec!["att-2"]);
    drop(st);
    assert!(control.get_snapshot().unresolved.is_none());
    assert!(!control.get_snapshot().sending);
}

/// ts: a turn the host refuses releases its uploads, while a lost turn keeps them for the retry
#[tokio::test]
async fn a_turn_the_host_refuses_releases_its_uploads_while_a_lost_turn_keeps_them_for_the_retry() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.inner.lock().unwrap().refuse_next_send = true;
    let err = control
        .send("First", ChatSendExtras { attachments: vec![notes_upload()], ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(err.code, "busy");
    assert!(host.inner.lock().unwrap().staged.is_empty());

    host.inner.lock().unwrap().lose_next_ack = true;
    let err2 = control
        .send("Second", ChatSendExtras { attachments: vec![notes_upload()], ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(err2.code, "outcome_unknown");
    assert!(host.inner.lock().unwrap().staged.is_empty());
    control.retry_unresolved().await.unwrap();
    let st = host.inner.lock().unwrap();
    assert_eq!(st.turns.len(), 1);
    assert_eq!(st.turns.values().next().unwrap().attachment_ids.as_deref(), Some(&["att-2".to_owned()][..]));
}

/// ts: dismissing a send that never arrived frees its uploads, so the next attachment still fits
#[tokio::test]
async fn dismissing_a_send_that_never_arrived_frees_its_uploads_so_the_next_attachment_still_fits() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    {
        let mut st = host.inner.lock().unwrap();
        st.upload_limit = 1;
        st.drop_next_send = true;
    }
    let err = control
        .send("First", ChatSendExtras { attachments: vec![notes_upload()], ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(err.code, "outcome_unknown");
    assert_eq!(host.inner.lock().unwrap().staged.len(), 1);

    control.dismiss_unresolved().await;
    control.send("Second", ChatSendExtras { attachments: vec![notes_upload()], ..Default::default() }).await.unwrap();
    let st = host.inner.lock().unwrap();
    assert_eq!(st.turns.values().map(|t| t.text.as_str()).collect::<Vec<_>>(), vec!["Second"]);
    assert!(st.staged.is_empty());
}

/// ts: a retry the host refuses frees the original uploads, so the next attachment still fits
#[tokio::test]
async fn a_retry_the_host_refuses_frees_the_original_uploads_so_the_next_attachment_still_fits() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    {
        let mut st = host.inner.lock().unwrap();
        st.upload_limit = 1;
        st.drop_next_send = true;
    }
    let err = control
        .send("First", ChatSendExtras { attachments: vec![notes_upload()], ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(err.code, "outcome_unknown");

    host.inner.lock().unwrap().refuse_next_send = true;
    assert_eq!(control.retry_unresolved().await.unwrap_err().code, "busy");
    assert!(control.get_snapshot().unresolved.is_none());

    control.send("Second", ChatSendExtras { attachments: vec![notes_upload()], ..Default::default() }).await.unwrap();
    assert_eq!(host.inner.lock().unwrap().turns.values().map(|t| t.text.as_str()).collect::<Vec<_>>(), vec!["Second"]);
}

/// ts: attachments and skills are refused when the host does not grant them, before anything is uploaded
#[tokio::test]
async fn attachments_and_skills_are_refused_when_the_host_does_not_grant_them_before_anything_is_uploaded() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.inner.lock().unwrap().granted = BTreeSet::from([HostChatCapability::Send]);
    assert_eq!(
        control
            .send("Read", ChatSendExtras { attachments: vec![notes_upload()], ..Default::default() })
            .await
            .unwrap_err()
            .code,
        "unsupported"
    );
    assert_eq!(
        control
            .send(
                "Run",
                ChatSendExtras {
                    skill: Some(SkillInvocationV1 {
                        invocation_id: "skl_review".into(),
                        display_name: "review".into(),
                        source: "workspace",
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err()
            .code,
        "unsupported"
    );
    assert!(host.inner.lock().unwrap().calls.is_empty());
}

/// ts: an acknowledged host turn with a lost response cannot be replayed after retention expires
#[tokio::test]
async fn an_acknowledged_host_turn_with_a_lost_response_cannot_be_replayed_after_retention_expires() {
    let host = FakeHost::new();
    let now = Arc::new(Mutex::new(1_791_288_000_000i64));
    let now_c = now.clone();
    let ledger = Arc::new(ChatIntentLedger::new(None, Some(Arc::new(move || *now_c.lock().unwrap()))));
    let control =
        ChatSessionControl::new(host.clone(), ChatSessionRef::new(&host.host_id, "chat-expired"), ledger).unwrap();
    let _detach = control.attach();

    host.inner.lock().unwrap().lose_next_ack = true;
    assert_eq!(
        control.send("Run the deployment", ChatSendExtras::default()).await.unwrap_err().code,
        "outcome_unknown"
    );
    *now.lock().unwrap() += 25 * 60 * 60 * 1_000;
    host.inner.lock().unwrap().turns.clear();
    let calls = host.inner.lock().unwrap().calls.len();
    assert_eq!(control.retry_unresolved().await.unwrap_err().code, "retry_expired");
    assert_eq!(host.inner.lock().unwrap().calls.len(), calls);
    assert_eq!(control.get_snapshot().unresolved.as_ref().map(|u| u.retry_allowed), Some(false));
    assert_eq!(control.send("Run the deployment", ChatSendExtras::default()).await.unwrap_err().code, "unresolved");
}

/// ts: saved ambiguous sends restore after renderer loss with exact attachment, skill and key identity
#[tokio::test]
async fn saved_ambiguous_sends_restore_after_renderer_loss_with_exact_attachment_skill_and_key_identity() {
    let disk = Arc::new(Mutex::new(Vec::<BoundIntent>::new()));
    let fail_save = Arc::new(Mutex::new(false));
    let identity = Arc::new(Mutex::new("paired-device-1".to_owned()));
    let store = Arc::new(PeerIntentStore::new(
        Arc::new(MemIntentStorage { disk: disk.clone(), fail_save }),
        Arc::new(MemIdentity { identity }),
    ));
    let persistence: Arc<dyn ChatIntentPersistence> = Arc::new(StorePersistence { store });

    let host = FakeHost::new();
    let r = ChatSessionRef::new(&host.host_id, "chat-restored");
    let first = ChatSessionControl::new(
        host.clone(),
        r.clone(),
        Arc::new(ChatIntentLedger::new(Some(persistence.clone()), None)),
    )
    .unwrap();
    let detach = first.attach();
    first.restore().await;
    host.inner.lock().unwrap().lose_next_ack = true;
    let err = first
        .send(
            "Inspect the attached notes",
            ChatSendExtras {
                attachments: vec![HostChatAttachmentUpload::Text {
                    name: "notes.txt".into(),
                    mime_type: "text/plain".into(),
                    text: "Release notes".into(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "outcome_unknown");
    assert_eq!(disk.lock().unwrap().len(), 1);
    let original_key =
        disk.lock().unwrap()[0].intent.get("idempotencyKey").and_then(|v| v.as_str()).unwrap().to_owned();
    detach();

    let restored =
        ChatSessionControl::new(host.clone(), r, Arc::new(ChatIntentLedger::new(Some(persistence), None))).unwrap();
    let _detach2 = restored.attach();
    restored.restore().await;
    let u = restored.get_snapshot().unresolved.expect("restored unresolved");
    assert_eq!(u.idempotency_key, original_key);
    assert_eq!(u.text.as_deref(), Some("Inspect the attached notes"));

    restored.retry_unresolved().await.unwrap();
    let st = host.inner.lock().unwrap();
    assert_eq!(st.turns.len(), 1);
    assert_eq!(st.turns.get(&original_key).and_then(|t| t.attachment_ids.as_ref()).map(Vec::len), Some(1));
    assert!(disk.lock().unwrap().is_empty());
}

/// ts: durable admission fails closed before sending and pairing replacement invalidates old retries
#[tokio::test]
async fn durable_admission_fails_closed_before_sending_and_pairing_replacement_invalidates_old_retries() {
    let disk = Arc::new(Mutex::new(Vec::<BoundIntent>::new()));
    let fail_save = Arc::new(Mutex::new(true));
    let identity = Arc::new(Mutex::new("first-device".to_owned()));
    let store = Arc::new(PeerIntentStore::new(
        Arc::new(MemIntentStorage { disk: disk.clone(), fail_save: fail_save.clone() }),
        Arc::new(MemIdentity { identity: identity.clone() }),
    ));
    let persistence: Arc<dyn ChatIntentPersistence> = Arc::new(StorePersistence { store });

    let host = FakeHost::new();
    let r = ChatSessionRef::new(&host.host_id, "chat-pairing");
    let control =
        ChatSessionControl::new(host.clone(), r, Arc::new(ChatIntentLedger::new(Some(persistence), None))).unwrap();
    let _detach = control.attach();
    control.restore().await;

    let err = control.send("Do work", ChatSendExtras::default()).await.unwrap_err();
    assert!(err.message.contains("disk full"));
    assert!(host.inner.lock().unwrap().calls.is_empty());

    *fail_save.lock().unwrap() = false;
    host.inner.lock().unwrap().lose_next_ack = true;
    assert_eq!(control.send("Do work", ChatSendExtras::default()).await.unwrap_err().code, "outcome_unknown");

    *identity.lock().unwrap() = "replacement-device".to_owned();
    let calls = host.inner.lock().unwrap().calls.len();
    let retry_err = control.retry_unresolved().await.unwrap_err();
    assert!(retry_err.message.to_ascii_lowercase().contains("pairing"), "got: {}", retry_err.message);
    assert_eq!(host.inner.lock().unwrap().calls.len(), calls);
    assert!(control.get_snapshot().unresolved.is_some());
}

/// ts: a second fork cannot replace an uncertain fork and restart retries the original key
#[tokio::test]
async fn a_second_fork_cannot_replace_an_uncertain_fork_and_restart_retries_the_original_key() {
    let disk = Arc::new(Mutex::new(Vec::<BoundIntent>::new()));
    let fail_save = Arc::new(Mutex::new(false));
    let identity = Arc::new(Mutex::new("paired-device-1".to_owned()));
    let store = Arc::new(PeerIntentStore::new(
        Arc::new(MemIntentStorage { disk: disk.clone(), fail_save }),
        Arc::new(MemIdentity { identity }),
    ));
    let persistence: Arc<dyn ChatIntentPersistence> = Arc::new(StorePersistence { store });

    let host = FakeHost::new();
    {
        let mut st = host.inner.lock().unwrap();
        st.granted.insert(HostChatCapability::Fork);
        st.lose_next_fork = true;
    }
    let r = ChatSessionRef::new(&host.host_id, "chat_1");
    let first = ChatSessionControl::new(
        host.clone(),
        r.clone(),
        Arc::new(ChatIntentLedger::new(Some(persistence.clone()), None)),
    )
    .unwrap();
    let _detach1 = first.attach();
    first.restore().await;

    assert_eq!(first.fork("message_a", "after", None, Some("rev1")).await.unwrap_err().code, "outcome_unknown");
    let err2 = first.fork("message_b", "after", None, Some("rev1")).await.unwrap_err();
    assert!(err2.message.contains("earlier fork"));
    assert_eq!(host.inner.lock().unwrap().fork_keys.len(), 1);

    let restored =
        ChatSessionControl::new(host.clone(), r, Arc::new(ChatIntentLedger::new(Some(persistence), None))).unwrap();
    let _detach2 = restored.attach();
    restored.restore().await;
    assert!(restored.get_snapshot().unresolved_fork);

    let forked = restored.fork("message_a", "after", None, Some("rev1")).await.unwrap();
    assert_eq!(forked.id, "fork_1");
    let unique: BTreeSet<String> = host.inner.lock().unwrap().fork_keys.iter().cloned().collect();
    assert_eq!(unique.len(), 1);
    assert!(disk.lock().unwrap().is_empty());
}

/// ts: a retried send repeats the model and effort it was first sent with
#[tokio::test]
async fn a_retried_send_repeats_the_model_and_effort_it_was_first_sent_with() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.inner.lock().unwrap().lose_next_ack = true;
    let err = control
        .send(
            "Go deeper",
            ChatSendExtras {
                model: Some(HostTurnModel { provider_id: "acme".into(), model_id: "deep".into() }),
                thinking_level: Some("high".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "outcome_unknown");

    control.retry_unresolved().await.unwrap();
    let st = host.inner.lock().unwrap();
    assert_eq!(st.send_bodies.len(), 2);
    for body in &st.send_bodies {
        assert_eq!(body.model, Some(HostTurnModel { provider_id: "acme".into(), model_id: "deep".into() }));
        assert_eq!(body.thinking_level.as_deref(), Some("high"));
    }
    assert_eq!(st.send_bodies[0].idempotency_key, st.send_bodies[1].idempotency_key);
}

/// ts: a lost voice steer is retried with its By voice marker
#[tokio::test]
async fn a_lost_voice_steer_is_retried_with_its_by_voice_marker() {
    let (host, control, _detach) = session(FakeHost::new(), "chat-1");
    host.inner.lock().unwrap().lose_next_input_ack = true;
    let err =
        control.submit_input("run-1", ChatRunInputMode::Steer, "Use staging", Some("voice".into())).await.unwrap_err();
    assert_eq!(err.code, "outcome_unknown");

    control.retry_unresolved().await.unwrap();
    let sources: Vec<Option<String>> =
        host.inner.lock().unwrap().input_bodies.iter().map(|b| b.input_source.clone()).collect();
    assert_eq!(sources, vec![Some("voice".into()), Some("voice".into())]);
}

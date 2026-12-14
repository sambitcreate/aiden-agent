//! 1:1 Rust port of `renderer/lib/hosts/chat-session-control.ts`.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_slash::catalog::SkillInvocationV1;

use crate::hosts::chat_intent_ledger::{
    ChatForkIntent, ChatIntent, ChatIntentKind, ChatIntentLedger, ChatIntentRef, IntentReplayFn, IntentSettleOutcome,
};
use crate::hosts::host_chat_adapter::{
    ChatRunInputAdmissionResult, ChatRunInputMode, HostAvailability, HostChatAdapter, HostChatApprovalInput,
    HostChatApprovalResult, HostChatAttachmentUpload, HostChatCapability, HostChatControlError, HostChatForkInput,
    HostChatForkSummaryInput, HostChatInput, HostChatLineage, HostChatQuestionInput, HostChatQuestionResult,
    HostChatRenameInput, HostChatSendInput, HostChatStatus, HostChatTurnReceipt, HostForkedChat, HostTurnModel,
    ReplayOutcome, SavedChatRequest, Unsubscribe, is_outcome_unknown, replay_chat_request,
};
use crate::types::mint_peer_idempotency_key;

/// `ChatSessionRef` (alias of `ChatIntentRef`).
pub type ChatSessionRef = ChatIntentRef;

/// `ChatSessionUnresolved`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSessionUnresolved {
    pub kind: ChatIntentKind,
    pub idempotency_key: String,
    pub text: Option<String>,
    pub message: String,
    pub retrying: bool,
    pub retry_allowed: bool,
}

/// `ChatSessionElsewhereNotice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSessionElsewhereNotice {
    pub kind: String,
    pub id: String,
    pub decision: Option<String>,
}

/// `ChatSessionSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSessionSnapshot {
    pub r: ChatSessionRef,
    pub status: HostChatStatus,
    pub sending: bool,
    pub stopping: bool,
    pub deciding_approval_id: Option<String>,
    pub answering_question_id: Option<String>,
    pub unresolved: Option<ChatSessionUnresolved>,
    pub elsewhere: Option<ChatSessionElsewhereNotice>,
    pub unresolved_fork: bool,
    pub recovery_error: Option<String>,
    pub recovering: bool,
}

/// `ChatSendExtras`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatSendExtras {
    pub attachments: Vec<HostChatAttachmentUpload>,
    pub skill: Option<SkillInvocationV1>,
    pub model: Option<HostTurnModel>,
    pub thinking_level: Option<String>,
}

fn offline_reason(avail: HostAvailability) -> &'static str {
    match avail {
        HostAvailability::Connecting => "Connecting to that computer…",
        HostAvailability::Offline => "That computer is offline. Nothing is sent until it is back online.",
        HostAvailability::Blocked => "That computer needs attention in Settings before it can be controlled.",
        HostAvailability::Online => "",
    }
}

pub fn unsupported_reason(capability: HostChatCapability) -> &'static str {
    match capability {
        HostChatCapability::Send => "That computer doesn't allow sending from here.",
        HostChatCapability::Cancel => "That computer doesn't allow stopping runs from here.",
        HostChatCapability::RespondApproval => {
            "Answer this approval on the other computer. It doesn't allow approvals from here."
        }
        HostChatCapability::AnswerQuestion => {
            "Answer this question on the other computer. It doesn't allow answers from here."
        }
        HostChatCapability::Steer => "That computer doesn't allow steering from here.",
        HostChatCapability::Rename => "That computer doesn't allow renaming from here.",
        HostChatCapability::Remove => "That computer doesn't allow deleting from here.",
        HostChatCapability::Attach => "That computer doesn't accept attachments from here.",
        HostChatCapability::Skills => "That computer doesn't allow skills from here.",
        HostChatCapability::CreateChat => "That computer doesn't allow new chats from here.",
        HostChatCapability::BrowseFolders => "That computer doesn't allow browsing its folders from here.",
        HostChatCapability::CreateWorkspace => "That computer doesn't allow new projects from here.",
        HostChatCapability::BotChats => "That computer doesn't allow Bot chats from here.",
        HostChatCapability::Fork => "That computer doesn't allow forking from here.",
        HostChatCapability::ForkSummary => "That computer doesn't allow fork summaries from here.",
        _ => "Not available for this chat.",
    }
}

/// `chatControlRefusal`.
pub fn chat_control_refusal(adapter: &dyn HostChatAdapter, capability: HostChatCapability) -> Option<String> {
    if !adapter.capabilities().contains(&capability) {
        return Some(unsupported_reason(capability).to_owned());
    }
    let status = adapter.status();
    if status.availability == HostAvailability::Online {
        None
    } else {
        Some(offline_reason(status.availability).to_owned())
    }
}

/// `stageAttachments`.
pub async fn stage_attachments(
    adapter: &dyn HostChatAdapter,
    chat_id: &str,
    uploads: &[HostChatAttachmentUpload],
) -> Result<Vec<String>, HostChatControlError> {
    if uploads.is_empty() {
        return Ok(Vec::new());
    }
    if !adapter.supports_upload_attachment() {
        return Err(HostChatControlError::new("unsupported", unsupported_reason(HostChatCapability::Attach)));
    }
    let mut staged = Vec::with_capacity(uploads.len());
    for upload in uploads {
        let Some(res) = adapter.upload_attachment(chat_id, upload.clone()).await else {
            release_attachments(adapter, chat_id, &staged).await;
            return Err(HostChatControlError::new("unsupported", unsupported_reason(HostChatCapability::Attach)));
        };
        match res {
            Ok(item) => staged.push(item.id),
            Err(err) => {
                release_attachments(adapter, chat_id, &staged).await;
                if is_outcome_unknown(&err) {
                    let mut out = HostChatControlError::new(
                        "upload_failed",
                        "An attachment didn't reach that computer. Nothing was sent; try again.",
                    );
                    out.retryable = Some(true);
                    return Err(out);
                }
                return Err(err);
            }
        }
    }
    Ok(staged)
}

/// `releaseAttachments` (best-effort drop of staged uploads).
pub async fn release_attachments(adapter: &dyn HostChatAdapter, chat_id: &str, ids: &[String]) {
    for id in ids {
        let _ignored = adapter.remove_attachment(chat_id, id).await;
    }
}

struct ControlState {
    snapshot: ChatSessionSnapshot,
    attached: bool,
    off_status: Option<Unsubscribe>,
    off_ledger: Option<Unsubscribe>,
    listeners: Vec<(u64, Arc<dyn Fn() + Send + Sync>)>,
    next_listener_id: u64,
}

/// `ChatSessionControl`: framework-free control for one chat on one host.
pub struct ChatSessionControl {
    pub adapter: Arc<dyn HostChatAdapter>,
    pub r: ChatSessionRef,
    ledger: Arc<ChatIntentLedger>,
    state: Mutex<ControlState>,
}

impl ChatSessionControl {
    pub fn new(
        adapter: Arc<dyn HostChatAdapter>,
        r: ChatSessionRef,
        ledger: Arc<ChatIntentLedger>,
    ) -> Result<Arc<Self>, String> {
        if adapter.host_id() != r.host_id {
            return Err("The adapter belongs to another host.".to_owned());
        }
        let (sending, unresolved, unresolved_fork) = Self::recorded_from(&ledger, &r);
        let snapshot = ChatSessionSnapshot {
            r: r.clone(),
            status: adapter.status(),
            sending,
            stopping: false,
            deciding_approval_id: None,
            answering_question_id: None,
            unresolved,
            elsewhere: None,
            unresolved_fork,
            recovery_error: None,
            recovering: true,
        };
        Ok(Arc::new(Self {
            adapter,
            r,
            ledger,
            state: Mutex::new(ControlState {
                snapshot,
                attached: false,
                off_status: None,
                off_ledger: None,
                listeners: Vec::new(),
                next_listener_id: 1,
            }),
        }))
    }

    fn recorded_from(ledger: &ChatIntentLedger, r: &ChatSessionRef) -> (bool, Option<ChatSessionUnresolved>, bool) {
        let unresolved = ledger.unresolved(r);
        let sending = ledger.sending(r);
        let unresolved_fork = ledger.fork_intent(r).is_some_and(|f| f.uncertain);
        let mapped = unresolved.map(|u| {
            let retry_allowed = ledger.retry_allowed_at(u.intent.created_at);
            ChatSessionUnresolved {
                kind: u.intent.kind,
                idempotency_key: u.intent.idempotency_key,
                text: u.intent.text,
                message: if retry_allowed {
                    "Couldn't confirm delivery.".to_owned()
                } else {
                    "Delivery is still unconfirmed. The safe retry window has ended; check the conversation on that computer before dismissing this notice.".to_owned()
                },
                retrying: u.retrying,
                retry_allowed,
            }
        });
        (sending, mapped, unresolved_fork)
    }

    pub fn attach(self: &Arc<Self>) -> Unsubscribe {
        let should_attach = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.attached {
                false
            } else {
                st.attached = true;
                true
            }
        };
        if should_attach {
            let weak_for_status = Arc::downgrade(self);
            let off_status = self.adapter.on_status(Arc::new(move |status| {
                if let Some(ctrl) = weak_for_status.upgrade() {
                    ctrl.update(|snap| snap.status = status);
                }
            }));
            let weak_for_ledger = Arc::downgrade(self);
            let off_ledger = self.ledger.subscribe_arc(
                &self.r,
                Arc::new(move || {
                    if let Some(ctrl) = weak_for_ledger.upgrade() {
                        let (sending, unresolved, unresolved_fork) = Self::recorded_from(&ctrl.ledger, &ctrl.r);
                        ctrl.update(|snap| {
                            snap.sending = sending;
                            snap.unresolved = unresolved;
                            snap.unresolved_fork = unresolved_fork;
                        });
                    }
                }),
            );
            {
                let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                st.off_status = Some(off_status);
                st.off_ledger = Some(off_ledger);
            }
            let (sending, unresolved, unresolved_fork) = Self::recorded_from(&self.ledger, &self.r);
            let status = self.adapter.status();
            self.update(|snap| {
                snap.status = status;
                snap.sending = sending;
                snap.unresolved = unresolved;
                snap.unresolved_fork = unresolved_fork;
            });
            if tokio::runtime::Handle::try_current().is_ok() {
                let ctrl = Arc::clone(self);
                tokio::spawn(async move {
                    ctrl.restore().await;
                });
            }
        }
        let ctrl = Arc::clone(self);
        Box::new(move || ctrl.detach())
    }

    pub async fn restore(&self) {
        self.update(|snap| {
            snap.recovering = true;
            snap.recovery_error = None;
        });
        let ready = if !self.ledger.is_ready(&self.r) { self.ledger.ready(&self.r).await } else { Ok(()) };
        match ready {
            Ok(()) => {
                let (sending, unresolved, unresolved_fork) = Self::recorded_from(&self.ledger, &self.r);
                self.update(|snap| {
                    snap.recovering = false;
                    snap.sending = sending;
                    snap.unresolved = unresolved;
                    snap.unresolved_fork = unresolved_fork;
                });
            }
            Err(_) => {
                self.update(|snap| {
                    snap.recovering = false;
                    snap.recovery_error =
                        Some("Couldn't restore saved requests. Retry before sending another message.".to_owned());
                });
            }
        }
    }

    pub fn detach(&self) {
        let (off_status, off_ledger) = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !st.attached {
                return;
            }
            st.attached = false;
            (st.off_status.take(), st.off_ledger.take())
        };
        if let Some(f) = off_status {
            f();
        }
        if let Some(f) = off_ledger {
            f();
        }
    }

    pub fn is_attached(&self) -> bool {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).attached
    }

    pub fn get_snapshot(&self) -> ChatSessionSnapshot {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.clone()
    }

    pub fn subscribe(self: &Arc<Self>, listener: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        let id = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = st.next_listener_id;
            st.next_listener_id += 1;
            st.listeners.push((id, listener));
            id
        };
        let ctrl = Arc::clone(self);
        Box::new(move || {
            let mut st = ctrl.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.listeners.retain(|(entry_id, _)| *entry_id != id);
        })
    }

    pub fn refusal(&self, capability: HostChatCapability) -> Option<String> {
        if let Some(err) =
            self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.recovery_error.clone()
        {
            return Some(err);
        }
        chat_control_refusal(self.adapter.as_ref(), capability)
    }

    fn guard(&self, capability: HostChatCapability) -> Result<(), HostChatControlError> {
        if let Some(reason) = self.refusal(capability) {
            let code =
                if self.adapter.capabilities().contains(&capability) { "host_unavailable" } else { "unsupported" };
            return Err(HostChatControlError::new(code, reason));
        }
        Ok(())
    }

    fn update(&self, f: impl FnOnce(&mut ChatSessionSnapshot)) {
        let listeners = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !st.attached {
                return;
            }
            f(&mut st.snapshot);
            st.listeners.iter().map(|(_, l)| Arc::clone(l)).collect::<Vec<_>>()
        };
        for l in listeners {
            l();
        }
    }

    pub fn submissions_settled(&self) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        self.ledger.submissions_settled(&self.r)
    }

    async fn run_intent(
        &self,
        kind: ChatIntentKind,
        text: Option<String>,
        build_request: impl FnOnce(&str) -> SavedChatRequest,
    ) -> Result<ReplayOutcome, HostChatControlError> {
        if !self.ledger.is_ready(&self.r) {
            self.ledger.ready(&self.r).await.map_err(|e| HostChatControlError::new("recovery_failed", e))?;
        }
        let key = mint_peer_idempotency_key();
        let req = build_request(&key);
        let chat_id = self.r.chat_id.clone();
        let durable = self.ledger.durable();
        let req_for_replay = req.clone();
        let replay: IntentReplayFn = Arc::new(move |adapter, _k| {
            let chat_id = chat_id.clone();
            let req_for_replay = req_for_replay.clone();
            Box::pin(async move { replay_chat_request(adapter.as_ref(), &chat_id, &req_for_replay, durable).await })
        });
        let mut intent = ChatIntent {
            kind,
            idempotency_key: key.clone(),
            text,
            attachment_ids: Vec::new(),
            created_at: None,
            request: Some(req.clone()),
            replay,
        };
        self.ledger.begin(&self.r, intent.clone());
        if let Err(err) = self.ledger.persist_intent(&self.r, &mut intent).await {
            self.ledger.settle(&self.r, &key, IntentSettleOutcome::Known);
            return Err(HostChatControlError::new("persist_failed", err));
        }
        if let Some(created_at) = intent.created_at {
            self.ledger.update_pending_intent(&self.r, &key, |i| i.created_at = Some(created_at));
        }
        match replay_chat_request(self.adapter.as_ref(), &self.r.chat_id, &req, durable).await {
            Ok(outcome) => {
                let _ignored = self.ledger.forget_saved(&self.r, &key).await;
                self.ledger.settle(&self.r, &key, IntentSettleOutcome::Known);
                Ok(outcome)
            }
            Err(err) => {
                let unknown = is_outcome_unknown(&err);
                if !unknown {
                    let _ignored = self.ledger.forget_saved(&self.r, &key).await;
                }
                self.ledger.settle(
                    &self.r,
                    &key,
                    if unknown { IntentSettleOutcome::Unknown } else { IntentSettleOutcome::Known },
                );
                Err(err)
            }
        }
    }

    pub async fn send(
        &self,
        text: impl Into<String>,
        extras: ChatSendExtras,
    ) -> Result<HostChatTurnReceipt, HostChatControlError> {
        let text = text.into();
        self.guard(HostChatCapability::Send)?;
        if !extras.attachments.is_empty() {
            self.guard(HostChatCapability::Attach)?;
        }
        if extras.skill.is_some() {
            self.guard(HostChatCapability::Skills)?;
        }
        if !self.ledger.is_ready(&self.r) {
            self.ledger.ready(&self.r).await.map_err(|e| HostChatControlError::new("recovery_failed", e))?;
        }
        self.guard(HostChatCapability::Send)?;
        if self.ledger.sending(&self.r) {
            return Err(HostChatControlError::new("busy", "A message is already being sent."));
        }
        if self.ledger.unresolved(&self.r).is_some() {
            return Err(HostChatControlError::new(
                "unresolved",
                "Retry or dismiss the message that may not have been sent first.",
            ));
        }
        let chat_id = self.r.chat_id.clone();
        let key = mint_peer_idempotency_key();
        let text_clone = text.clone();
        let skill_clone = extras.skill.clone();
        let model_clone = extras.model.clone();
        let thinking_clone = extras.thinking_level.clone();
        let durable = self.ledger.durable();
        let placeholder_replay: IntentReplayFn = Arc::new({
            let chat_id = chat_id.clone();
            let text_clone = text_clone.clone();
            let skill_clone = skill_clone.clone();
            let model_clone = model_clone.clone();
            let thinking_clone = thinking_clone.clone();
            move |adapter, idempotency_key| {
                let chat_id = chat_id.clone();
                let input = HostChatSendInput {
                    saved_intent: Some(durable),
                    text: text_clone.clone(),
                    idempotency_key,
                    attachment_ids: None,
                    skill: skill_clone.clone(),
                    model: model_clone.clone(),
                    thinking_level: thinking_clone.clone(),
                };
                Box::pin(async move { adapter.send(&chat_id, input).await.map(ReplayOutcome::Send) })
            }
        });
        let mut intent = ChatIntent {
            kind: ChatIntentKind::Send,
            idempotency_key: key.clone(),
            text: Some(text.clone()),
            attachment_ids: Vec::new(),
            created_at: None,
            request: None,
            replay: placeholder_replay,
        };
        self.ledger.begin(&self.r, intent.clone());

        let attachment_ids = match stage_attachments(self.adapter.as_ref(), &chat_id, &extras.attachments).await {
            Ok(ids) => ids,
            Err(err) => {
                self.ledger.settle(&self.r, &key, IntentSettleOutcome::Known);
                return Err(err);
            }
        };

        let send_input = HostChatSendInput {
            saved_intent: None,
            text: text.clone(),
            idempotency_key: key.clone(),
            attachment_ids: (!attachment_ids.is_empty()).then(|| attachment_ids.clone()),
            skill: extras.skill,
            model: extras.model,
            thinking_level: extras.thinking_level,
        };
        let req = SavedChatRequest::Send(send_input);
        intent.attachment_ids = attachment_ids.clone();
        intent.request = Some(req.clone());
        let req_for_replay = req.clone();
        let chat_id_for_replay = chat_id.clone();
        let replay: IntentReplayFn = Arc::new(move |adapter, _k| {
            let chat_id = chat_id_for_replay.clone();
            let req_for_replay = req_for_replay.clone();
            Box::pin(async move { replay_chat_request(adapter.as_ref(), &chat_id, &req_for_replay, durable).await })
        });
        intent.replay = replay.clone();

        if let Err(err) = self.ledger.persist_intent(&self.r, &mut intent).await {
            self.ledger.settle(&self.r, &key, IntentSettleOutcome::Known);
            release_attachments(self.adapter.as_ref(), &chat_id, &attachment_ids).await;
            return Err(HostChatControlError::new("persist_failed", err));
        }
        let persisted_created_at = intent.created_at;
        self.ledger.update_pending_intent(&self.r, &key, move |pending| {
            pending.attachment_ids = attachment_ids.clone();
            pending.request = Some(req.clone());
            pending.created_at = persisted_created_at;
            pending.replay = replay;
        });

        let Some(saved_request) = intent.request.as_ref() else {
            return Err(HostChatControlError::new("invalid_intent", "Missing saved chat request."));
        };
        match replay_chat_request(self.adapter.as_ref(), &chat_id, saved_request, durable).await {
            Ok(ReplayOutcome::Send(receipt)) => {
                let _ignored = self.ledger.forget_saved(&self.r, &key).await;
                self.ledger.settle(&self.r, &key, IntentSettleOutcome::Known);
                Ok(receipt)
            }
            Ok(_) => unreachable!("send replay returned non-send outcome"),
            Err(err) => {
                let unknown = is_outcome_unknown(&err);
                if !unknown {
                    let _ignored = self.ledger.forget_saved(&self.r, &key).await;
                }
                self.ledger.settle(
                    &self.r,
                    &key,
                    if unknown { IntentSettleOutcome::Unknown } else { IntentSettleOutcome::Known },
                );
                if !unknown {
                    release_attachments(self.adapter.as_ref(), &chat_id, &intent.attachment_ids).await;
                }
                Err(err)
            }
        }
    }

    pub async fn retry_unresolved(&self) -> Result<(), HostChatControlError> {
        let Some(unresolved) = self.ledger.unresolved(&self.r) else {
            return Ok(());
        };
        if unresolved.retrying {
            return Ok(());
        }
        let intent = unresolved.intent;
        if !self.ledger.retry_allowed_at(intent.created_at) {
            let (sending, u, uf) = Self::recorded_from(&self.ledger, &self.r);
            self.update(|snap| {
                snap.sending = sending;
                snap.unresolved = u;
                snap.unresolved_fork = uf;
            });
            return Err(HostChatControlError::new(
                "retry_expired",
                "The safe retry window has ended. Check the conversation on that computer before starting a new attempt.",
            ));
        }
        let cap = match intent.kind {
            ChatIntentKind::Send => HostChatCapability::Send,
            ChatIntentKind::Cancel => HostChatCapability::Cancel,
            ChatIntentKind::RespondApproval => HostChatCapability::RespondApproval,
            ChatIntentKind::AnswerQuestion => HostChatCapability::AnswerQuestion,
            ChatIntentKind::SubmitInput => HostChatCapability::Steer,
        };
        self.guard(cap)?;
        self.ledger.retrying(&self.r, &intent.idempotency_key, true);
        if let Err(err) = self.ledger.validate_retry_intent(&self.r, &intent).await {
            self.ledger.retrying(&self.r, &intent.idempotency_key, false);
            return Err(HostChatControlError::new("retry_expired", err));
        }
        if let Err(err) = self.guard(cap) {
            self.ledger.retrying(&self.r, &intent.idempotency_key, false);
            return Err(err);
        }
        let res = if let Some(req) = &intent.request {
            replay_chat_request(self.adapter.as_ref(), &self.r.chat_id, req, self.ledger.durable()).await
        } else {
            (intent.replay)(Arc::clone(&self.adapter), intent.idempotency_key.clone()).await
        };
        match res {
            Ok(_) => {
                let _ignored = self.ledger.forget_saved(&self.r, &intent.idempotency_key).await;
                self.ledger.resolve(&self.r, &intent.idempotency_key);
                Ok(())
            }
            Err(err) => {
                if is_outcome_unknown(&err) {
                    self.ledger.retrying(&self.r, &intent.idempotency_key, false);
                } else {
                    let _ignored = self.ledger.forget_saved(&self.r, &intent.idempotency_key).await;
                    self.ledger.resolve(&self.r, &intent.idempotency_key);
                    release_attachments(self.adapter.as_ref(), &self.r.chat_id, &intent.attachment_ids).await;
                }
                Err(err)
            }
        }
    }

    pub async fn dismiss_unresolved(&self) -> Option<ChatSessionUnresolved> {
        let recorded = self.ledger.unresolved(&self.r)?;
        let (_, unresolved, _) = Self::recorded_from(&self.ledger, &self.r);
        let unresolved = unresolved?;
        let _ignored = self.ledger.forget_saved(&self.r, &recorded.intent.idempotency_key).await;
        self.ledger.resolve(&self.r, &recorded.intent.idempotency_key);
        release_attachments(self.adapter.as_ref(), &self.r.chat_id, &recorded.intent.attachment_ids).await;
        Some(unresolved)
    }

    pub async fn cancel(&self, run_id: impl Into<String>) -> Result<bool, HostChatControlError> {
        self.guard(HostChatCapability::Cancel)?;
        if self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.stopping {
            return Ok(false);
        }
        let run_id = run_id.into();
        self.update(|snap| snap.stopping = true);
        let res = self
            .run_intent(ChatIntentKind::Cancel, None, move |key| SavedChatRequest::Cancel {
                run_id,
                idempotency_key: key.to_owned(),
            })
            .await;
        self.update(|snap| snap.stopping = false);
        match res? {
            ReplayOutcome::Cancel(stopped) => Ok(stopped),
            _ => unreachable!(),
        }
    }

    pub async fn respond_approval(
        &self,
        mut input: HostChatApprovalInput,
    ) -> Result<Option<HostChatApprovalResult>, HostChatControlError> {
        self.guard(HostChatCapability::RespondApproval)?;
        if self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.deciding_approval_id.is_some()
        {
            return Ok(None);
        }
        let approval_id = input.approval_id.clone();
        self.update(|snap| snap.deciding_approval_id = Some(approval_id.clone()));
        let res = self
            .run_intent(ChatIntentKind::RespondApproval, None, move |key| {
                input.idempotency_key = Some(key.to_owned());
                SavedChatRequest::RespondApproval(input)
            })
            .await;
        self.update(|snap| snap.deciding_approval_id = None);
        let ReplayOutcome::RespondApproval(result) = res? else { unreachable!() };
        if let HostChatApprovalResult::Elsewhere { ref decision } = result {
            let decision = decision.clone();
            self.update(|snap| {
                snap.elsewhere =
                    Some(ChatSessionElsewhereNotice { kind: "approval".to_owned(), id: approval_id, decision });
            });
        }
        Ok(Some(result))
    }

    pub async fn answer_question(
        &self,
        mut input: HostChatQuestionInput,
    ) -> Result<Option<HostChatQuestionResult>, HostChatControlError> {
        self.guard(HostChatCapability::AnswerQuestion)?;
        if self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.answering_question_id.is_some()
        {
            return Ok(None);
        }
        let prompt_id = input.prompt_id.clone();
        self.update(|snap| snap.answering_question_id = Some(prompt_id.clone()));
        let res = self
            .run_intent(ChatIntentKind::AnswerQuestion, None, move |key| {
                input.idempotency_key = Some(key.to_owned());
                SavedChatRequest::AnswerQuestion(input)
            })
            .await;
        self.update(|snap| snap.answering_question_id = None);
        let ReplayOutcome::AnswerQuestion(result) = res? else { unreachable!() };
        if result.status.as_deref() == Some("elsewhere") {
            self.update(|snap| {
                snap.elsewhere =
                    Some(ChatSessionElsewhereNotice { kind: "question".to_owned(), id: prompt_id, decision: None });
            });
        }
        Ok(Some(result))
    }

    pub async fn submit_input(
        &self,
        run_id: impl Into<String>,
        mode: ChatRunInputMode,
        text: impl Into<String>,
        input_source: Option<String>,
    ) -> Result<ChatRunInputAdmissionResult, HostChatControlError> {
        self.guard(HostChatCapability::Steer)?;
        let run_id = run_id.into();
        let text = text.into();
        let text_for_intent = text.clone();
        let res = self
            .run_intent(ChatIntentKind::SubmitInput, Some(text_for_intent), move |key| {
                SavedChatRequest::SubmitInput(HostChatInput {
                    saved_intent: None,
                    run_id,
                    mode,
                    text,
                    idempotency_key: Some(key.to_owned()),
                    input_source,
                })
            })
            .await?;
        let ReplayOutcome::SubmitInput(admission) = res else { unreachable!() };
        Ok(admission)
    }

    pub async fn rename(&self, title: impl Into<String>, revision: Option<String>) -> Result<(), HostChatControlError> {
        self.guard(HostChatCapability::Rename)?;
        self.adapter.rename(&self.r.chat_id, HostChatRenameInput { title: title.into(), revision }).await
    }

    pub async fn remove(&self, revision: Option<&str>) -> Result<(), HostChatControlError> {
        self.guard(HostChatCapability::Remove)?;
        self.adapter.remove(&self.r.chat_id, revision).await
    }

    pub async fn fork(
        &self,
        message_id: impl Into<String>,
        position: impl Into<String>,
        summary: Option<HostChatForkSummaryInput>,
        revision: Option<&str>,
    ) -> Result<HostForkedChat, HostChatControlError> {
        self.guard(if summary.is_some() { HostChatCapability::ForkSummary } else { HostChatCapability::Fork })?;
        let revision = revision
            .filter(|r| !r.is_empty())
            .ok_or_else(|| HostChatControlError::new("invalid", "Load the chat before forking it."))?;
        let message_id = message_id.into();
        let position = position.into();
        let signature = serde_json::json!([message_id, position, summary, revision]).to_string();
        if !self.ledger.is_ready(&self.r) {
            self.ledger.ready(&self.r).await.map_err(|e| HostChatControlError::new("recovery_failed", e))?;
        }
        let previous = self.ledger.fork_intent(&self.r);
        if let Some(prev) = &previous
            && (!self.ledger.retry_allowed_at(prev.created_at) || prev.signature != signature)
        {
            return Err(HostChatControlError::new(
                "retry_expired",
                "An earlier fork is unconfirmed. Check that computer for that fork before creating another.",
            ));
        }
        let key = previous.as_ref().map(|p| p.idempotency_key.clone()).unwrap_or_else(mint_peer_idempotency_key);
        let fork_input = HostChatForkInput {
            saved_intent: Some(self.ledger.durable()),
            message_id,
            position,
            summary,
            revision: revision.to_owned(),
            idempotency_key: key.clone(),
        };
        let mut intent = previous.clone().unwrap_or_else(|| ChatForkIntent {
            signature: signature.clone(),
            idempotency_key: key.clone(),
            created_at: None,
            request: Some(SavedChatRequest::Fork { input: fork_input.clone(), signature }),
            uncertain: false,
        });
        self.ledger.begin_fork(&self.r, intent.clone());
        let prep = if previous.is_some() {
            self.ledger.validate_retry_fork(&self.r, &intent).await
        } else {
            self.ledger.persist_fork(&self.r, &mut intent).await
        };
        if let Err(err) = prep {
            if previous.is_none() {
                let _ignored = self.ledger.forget_saved(&self.r, &key).await;
                self.ledger.settle_fork(&self.r, &key);
            } else {
                intent.uncertain = true;
                self.ledger.begin_fork(&self.r, intent);
            }
            return Err(HostChatControlError::new("retry_expired", err));
        }
        let res = match self.adapter.fork(&self.r.chat_id, fork_input).await {
            Some(r) => r,
            None => Err(HostChatControlError::new("unsupported", unsupported_reason(HostChatCapability::Fork))),
        };
        match res {
            Ok(forked) => {
                let _ignored = self.ledger.forget_saved(&self.r, &key).await;
                self.ledger.settle_fork(&self.r, &key);
                Ok(forked)
            }
            Err(err) => {
                if !is_outcome_unknown(&err) && err.code != "retry_expired" {
                    let _ignored = self.ledger.forget_saved(&self.r, &key).await;
                    self.ledger.settle_fork(&self.r, &key);
                } else {
                    intent.uncertain = true;
                    self.ledger.begin_fork(&self.r, intent);
                }
                Err(err)
            }
        }
    }

    pub async fn dismiss_fork(&self) {
        let Some(fork) = self.ledger.fork_intent(&self.r) else { return };
        if !fork.uncertain {
            return;
        }
        let _ignored = self.ledger.forget_saved(&self.r, &fork.idempotency_key).await;
        self.ledger.settle_fork(&self.r, &fork.idempotency_key);
    }

    pub async fn fork_summary(&self, action: &str) -> Result<HostChatLineage, HostChatControlError> {
        self.guard(HostChatCapability::ForkSummary)?;
        match self.adapter.fork_summary(&self.r.chat_id, action).await {
            Some(res) => res,
            None => Err(HostChatControlError::new("unsupported", unsupported_reason(HostChatCapability::ForkSummary))),
        }
    }

    pub async fn cancel_fork_summary(&self) -> Result<bool, HostChatControlError> {
        self.guard(HostChatCapability::ForkSummary)?;
        match self.adapter.cancel_fork_summary(&self.r.chat_id).await {
            Some(res) => res,
            None => Err(HostChatControlError::new("unsupported", unsupported_reason(HostChatCapability::ForkSummary))),
        }
    }

    pub fn dismiss_elsewhere(&self) {
        self.update(|snap| snap.elsewhere = None);
    }
}

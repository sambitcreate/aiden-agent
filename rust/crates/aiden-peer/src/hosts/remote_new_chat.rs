//! 1:1 Rust port of `renderer/lib/hosts/remote-new-chat.ts`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::hosts::chat_intent_ledger::{
    ChatIntent, ChatIntentKind, ChatIntentLedger, ChatIntentRef, IntentReplayFn, IntentSettleOutcome,
};
use crate::hosts::chat_session_control::{chat_control_refusal, release_attachments, stage_attachments};
use crate::hosts::host_chat_adapter::{
    HostChatAdapter, HostChatAttachmentUpload, HostChatCapability, HostChatControlError, HostChatSendInput,
    HostChatStatus, HostChatTurnReceipt, ReplayOutcome, SavedChatRequest, Unsubscribe, is_outcome_unknown,
};
use crate::hosts::host_resources::{
    HostBrowserEntry, HostBrowserLocation, HostBrowserRoot, HostCreatedChat, HostCreatedWorkspace, HostFolderSelection,
    HostNewChatInput, HostWorkspaceCreate,
};
use crate::types::{HostResource, host_resource_key, mint_peer_idempotency_key};

const FIRST_TURN_MESSAGE: &str = "Your first message may not have been sent.";

/// `remoteNewChatDraftKey`.
pub fn remote_new_chat_draft_key(host_id: &str) -> Result<String, String> {
    host_resource_key(&HostResource { host_id: host_id.to_owned(), resource_id: "draft:new-chat".to_owned() })
}

/// `RemoteNewChatHost`.
#[async_trait]
pub trait RemoteNewChatHost: HostChatAdapter {
    async fn create_chat(
        &self,
        input: HostNewChatInput,
        idempotency_key: String,
    ) -> Result<HostCreatedChat, HostChatControlError>;
    async fn create_workspace(
        &self,
        body: HostWorkspaceCreate,
        idempotency_key: String,
    ) -> Result<HostCreatedWorkspace, HostChatControlError>;
    async fn create_bot_chat(
        &self,
        bot_id: &str,
        idempotency_key: String,
    ) -> Result<HostCreatedChat, HostChatControlError>;
    async fn select_folder(&self, location: &str) -> Result<HostFolderSelection, HostChatControlError>;
}

/// `RemoteNewChatUnresolved`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteNewChatUnresolved {
    pub chat_id: String,
    pub text: String,
    pub message: String,
    pub retrying: bool,
}

/// `RemoteNewChatSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteNewChatSnapshot {
    pub status: HostChatStatus,
    pub starting: bool,
    pub unresolved: Option<RemoteNewChatUnresolved>,
}

/// `RemoteNewChatStarted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteNewChatStarted {
    pub chat_id: String,
    pub receipt: HostChatTurnReceipt,
}

/// `HostFolderChoice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFolderChoice {
    pub identity: String,
    pub location: String,
}

/// `HostFolderPlace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFolderPlace {
    pub location: HostBrowserLocation,
    pub trail: Vec<String>,
}

/// `hostFolderPlaces`.
pub fn host_folder_place_root(root: &HostBrowserRoot) -> HostFolderPlace {
    HostFolderPlace {
        location: HostBrowserLocation { label: root.label.clone(), location: root.location.clone() },
        trail: vec![root.id.clone()],
    }
}

pub fn host_folder_place_entry(from: &HostFolderPlace, entry: &HostBrowserEntry) -> HostFolderPlace {
    let mut trail = from.trail.clone();
    trail.push(entry.id.clone());
    HostFolderPlace {
        location: HostBrowserLocation { label: entry.name.clone(), location: entry.location.clone() },
        trail,
    }
}

pub fn host_folder_place_ancestor(
    from: &HostFolderPlace,
    crumb: &HostBrowserLocation,
    index: usize,
) -> HostFolderPlace {
    let end = (index + 1).min(from.trail.len());
    HostFolderPlace { location: crumb.clone(), trail: from.trail[..end].to_vec() }
}

/// `hostFolderChoice`.
pub fn host_folder_choice(place: &HostFolderPlace) -> HostFolderChoice {
    let first = place.trail.first().map(String::as_str);
    let last = place.trail.last().map(String::as_str);
    HostFolderChoice {
        identity: serde_json::json!([first, last]).to_string(),
        location: place.location.location.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingChat {
    signature: String,
    key: String,
    chat_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingIntent {
    key: String,
    body: Option<HostWorkspaceCreate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FirstTurn {
    chat_id: String,
    key: String,
    signature: String,
}

#[derive(Default)]
struct HostNewChatState {
    pending: Option<PendingChat>,
    starting: bool,
    first_turn: Option<FirstTurn>,
    intents: BTreeMap<String, PendingIntent>,
}

type NewChatListenerList = Vec<(u64, Arc<dyn Fn() + Send + Sync>)>;

struct MemoryInner {
    hosts: BTreeMap<String, HostNewChatState>,
    listeners: BTreeMap<String, NewChatListenerList>,
    next_id: u64,
}

impl Default for MemoryInner {
    fn default() -> Self {
        Self { hosts: BTreeMap::new(), listeners: BTreeMap::new(), next_id: 1 }
    }
}

/// `RemoteNewChatMemory`.
pub struct RemoteNewChatMemory {
    inner: Mutex<MemoryInner>,
}

impl Default for RemoteNewChatMemory {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteNewChatMemory {
    pub fn new() -> Self {
        Self { inner: Mutex::new(MemoryInner::default()) }
    }

    fn set_first_turn(&self, host_id: &str, first_turn: Option<FirstTurn>) {
        let changed = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let st = inner.hosts.entry(host_id.to_owned()).or_default();
            if st.first_turn == first_turn {
                false
            } else {
                st.first_turn = first_turn;
                true
            }
        };
        if changed {
            self.changed(host_id);
        }
    }

    fn set_starting(&self, host_id: &str, starting: bool) {
        let changed = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let st = inner.hosts.entry(host_id.to_owned()).or_default();
            if st.starting == starting {
                false
            } else {
                st.starting = starting;
                true
            }
        };
        if changed {
            self.changed(host_id);
        }
    }

    fn subscribe(self: &Arc<Self>, host_id: &str, listener: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        let id = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = inner.next_id;
            inner.next_id += 1;
            inner.listeners.entry(host_id.to_owned()).or_default().push((id, listener));
            id
        };
        let mem = Arc::clone(self);
        let host_id = host_id.to_owned();
        Box::new(move || {
            let mut inner = mem.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(list) = inner.listeners.get_mut(&host_id) {
                list.retain(|(entry_id, _)| *entry_id != id);
                if list.is_empty() {
                    inner.listeners.remove(&host_id);
                }
            }
        })
    }

    fn changed(&self, host_id: &str) {
        let listeners: Vec<_> = {
            let inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.listeners.get(host_id).map(|l| l.iter().map(|(_, f)| Arc::clone(f)).collect()).unwrap_or_default()
        };
        for l in listeners {
            l();
        }
    }
}

fn target_signature(target: &HostNewChatInput) -> String {
    serde_json::json!([
        target.workspace_id,
        target.model.as_ref().map(|m| m.provider_id.as_str()),
        target.model.as_ref().map(|m| m.model_id.as_str())
    ])
    .to_string()
}

fn first_turn_input(text: &str, idempotency_key: &str, attachment_ids: &[String]) -> HostChatSendInput {
    HostChatSendInput {
        saved_intent: None,
        text: text.to_owned(),
        idempotency_key: idempotency_key.to_owned(),
        attachment_ids: (!attachment_ids.is_empty()).then(|| attachment_ids.to_vec()),
        skill: None,
        model: None,
        thinking_level: None,
    }
}

struct NewChatCtrlInner {
    snapshot: RemoteNewChatSnapshot,
    listeners: Vec<(u64, Arc<dyn Fn() + Send + Sync>)>,
    next_id: u64,
    off_status: Option<Unsubscribe>,
    off_memory: Option<Unsubscribe>,
    off_ledger: Option<Unsubscribe>,
}

/// `RemoteNewChatControl`.
pub struct RemoteNewChatControl {
    pub host: Arc<dyn RemoteNewChatHost>,
    ledger: Arc<ChatIntentLedger>,
    memory: Arc<RemoteNewChatMemory>,
    inner: Mutex<NewChatCtrlInner>,
}

impl RemoteNewChatControl {
    pub fn new(
        host: Arc<dyn RemoteNewChatHost>,
        ledger: Arc<ChatIntentLedger>,
        memory: Arc<RemoteNewChatMemory>,
    ) -> Arc<Self> {
        let starting = memory
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hosts
            .get(host.host_id())
            .is_some_and(|h| h.starting);
        let unresolved = Self::first_turn_from(host.host_id(), &memory, &ledger);
        let snapshot = RemoteNewChatSnapshot { status: host.status(), starting, unresolved };
        Arc::new(Self {
            host,
            ledger,
            memory,
            inner: Mutex::new(NewChatCtrlInner {
                snapshot,
                listeners: Vec::new(),
                next_id: 1,
                off_status: None,
                off_memory: None,
                off_ledger: None,
            }),
        })
    }

    fn first_turn_from(
        host_id: &str,
        memory: &RemoteNewChatMemory,
        ledger: &ChatIntentLedger,
    ) -> Option<RemoteNewChatUnresolved> {
        let turn = memory
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hosts
            .get(host_id)
            .and_then(|h| h.first_turn.clone())?;
        let recorded = ledger.unresolved(&ChatIntentRef::new(host_id, &turn.chat_id))?;
        if recorded.intent.idempotency_key != turn.key {
            return None;
        }
        Some(RemoteNewChatUnresolved {
            chat_id: turn.chat_id,
            text: recorded.intent.text.unwrap_or_default(),
            message: FIRST_TURN_MESSAGE.to_owned(),
            retrying: recorded.retrying,
        })
    }

    pub fn attach(self: &Arc<Self>) -> Unsubscribe {
        let should_attach = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).off_status.is_none();
        if should_attach {
            let weak_s = Arc::downgrade(self);
            let off_status = self.host.on_status(Arc::new(move |status| {
                if let Some(c) = weak_s.upgrade() {
                    c.update(|snap| snap.status = status);
                }
            }));
            let weak_m = Arc::downgrade(self);
            let off_memory = self.memory.subscribe(
                self.host.host_id(),
                Arc::new(move || {
                    if let Some(c) = weak_m.upgrade() {
                        c.follow();
                    }
                }),
            );
            {
                let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                inner.off_status = Some(off_status);
                inner.off_memory = Some(off_memory);
            }
            self.follow();
            let status = self.host.status();
            self.update(|snap| snap.status = status);
        }
        let ctrl = Arc::clone(self);
        Box::new(move || {
            let (a, b, c) = {
                let mut inner = ctrl.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                (inner.off_status.take(), inner.off_memory.take(), inner.off_ledger.take())
            };
            if let Some(f) = a {
                f();
            }
            if let Some(f) = b {
                f();
            }
            if let Some(f) = c {
                f();
            }
        })
    }

    fn follow(self: &Arc<Self>) {
        let old = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).off_ledger.take();
        if let Some(f) = old {
            f();
        }
        let turn = self
            .memory
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hosts
            .get(self.host.host_id())
            .and_then(|h| h.first_turn.clone());
        if let Some(turn) = turn {
            let weak = Arc::downgrade(self);
            let off = self.ledger.subscribe_arc(
                &ChatIntentRef::new(self.host.host_id(), &turn.chat_id),
                Arc::new(move || {
                    if let Some(c) = weak.upgrade() {
                        c.refresh();
                    }
                }),
            );
            self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).off_ledger = Some(off);
        }
        self.refresh();
    }

    fn refresh(&self) {
        let unresolved = Self::first_turn_from(self.host.host_id(), &self.memory, &self.ledger);
        let has_turn = self
            .memory
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hosts
            .get(self.host.host_id())
            .is_some_and(|h| h.first_turn.is_some());
        if unresolved.is_none() && has_turn {
            self.memory.set_first_turn(self.host.host_id(), None);
        }
        let starting = self
            .memory
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hosts
            .get(self.host.host_id())
            .is_some_and(|h| h.starting);
        self.update(|snap| {
            snap.unresolved = unresolved;
            snap.starting = starting;
        });
    }

    fn update(&self, f: impl FnOnce(&mut RemoteNewChatSnapshot)) {
        let listeners = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            f(&mut inner.snapshot);
            inner.listeners.iter().map(|(_, l)| Arc::clone(l)).collect::<Vec<_>>()
        };
        for l in listeners {
            l();
        }
    }

    pub fn get_snapshot(&self) -> RemoteNewChatSnapshot {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.clone()
    }

    pub fn subscribe(self: &Arc<Self>, listener: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        let id = {
            let mut inner = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = inner.next_id;
            inner.next_id += 1;
            inner.listeners.push((id, listener));
            id
        };
        let ctrl = Arc::clone(self);
        Box::new(move || {
            ctrl.inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .listeners
                .retain(|(entry_id, _)| *entry_id != id);
        })
    }

    pub fn refusal(&self, capability: HostChatCapability) -> Option<String> {
        chat_control_refusal(self.host.as_ref(), capability)
    }

    fn guard(&self, capability: HostChatCapability) -> Result<(), HostChatControlError> {
        if let Some(reason) = self.refusal(capability) {
            let caps: BTreeSet<HostChatCapability> = self.host.capabilities();
            let code = if caps.contains(&capability) { "host_unavailable" } else { "unsupported" };
            return Err(HostChatControlError::new(code, reason));
        }
        Ok(())
    }

    fn set_starting(&self, starting: bool) {
        self.memory.set_starting(self.host.host_id(), starting);
        if self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).off_memory.is_none() {
            self.update(|snap| snap.starting = starting);
        }
    }

    pub async fn start(
        &self,
        target: HostNewChatInput,
        text: impl Into<String>,
        uploads: &[HostChatAttachmentUpload],
    ) -> Result<RemoteNewChatStarted, HostChatControlError> {
        let text = text.into();
        self.guard(HostChatCapability::CreateChat)?;
        self.guard(HostChatCapability::Send)?;
        if !uploads.is_empty() {
            self.guard(HostChatCapability::Attach)?;
        }
        if Self::first_turn_from(self.host.host_id(), &self.memory, &self.ledger).is_some() {
            return Err(HostChatControlError::new(
                "unresolved",
                "Retry or dismiss the message that may not have been sent first.",
            ));
        }
        let signature = target_signature(&target);
        let mut pending = {
            let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let st = mem.hosts.entry(self.host.host_id().to_owned()).or_default();
            if st.starting {
                return Err(HostChatControlError::new("busy", "Your new chat is still starting."));
            }
            match st.pending.as_ref() {
                Some(p) if p.signature == signature => p.clone(),
                _ => {
                    let fresh =
                        PendingChat { signature: signature.clone(), key: mint_peer_idempotency_key(), chat_id: None };
                    st.pending = Some(fresh.clone());
                    fresh
                }
            }
        };
        let pending_key = pending.key.clone();
        let clear_pending = || {
            let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(st) = mem.hosts.get_mut(self.host.host_id())
                && st.pending.as_ref().is_some_and(|p| p.key == pending_key)
            {
                st.pending = None;
            }
        };

        self.set_starting(true);
        let result = async {
            if pending.chat_id.is_none() {
                match self.host.create_chat(target, pending.key.clone()).await {
                    Ok(created) => {
                        pending.chat_id = Some(created.id.clone());
                        let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if let Some(st) = mem.hosts.get_mut(self.host.host_id())
                            && let Some(p) = &mut st.pending
                            && p.key == pending_key
                        {
                            p.chat_id = Some(created.id);
                        }
                    }
                    Err(err) => {
                        if !is_outcome_unknown(&err) {
                            clear_pending();
                            return Err(err);
                        }
                        let mut out = HostChatControlError::new(
                            "create_unconfirmed",
                            "That computer didn't confirm the new chat. Send again to continue; it won't create a second one.",
                        );
                        out.retryable = Some(true);
                        return Err(out);
                    }
                }
            }
            let Some(chat_id) = pending.chat_id.clone() else {
                return Err(HostChatControlError::new("create_unconfirmed", "Missing created chat id."));
            };
            let r = ChatIntentRef::new(self.host.host_id(), &chat_id);
            let attachment_ids = stage_attachments(self.host.as_ref(), &chat_id, uploads).await?;
            let key = mint_peer_idempotency_key();
            let input = first_turn_input(&text, &key, &attachment_ids);
            let req = SavedChatRequest::Send(input.clone());
            let chat_id_c = chat_id.clone();
            let text_c = text.clone();
            let att_c = attachment_ids.clone();
            let replay: IntentReplayFn = Arc::new(move |adapter, idempotency_key| {
                let chat_id = chat_id_c.clone();
                let inp = first_turn_input(&text_c, &idempotency_key, &att_c);
                Box::pin(async move { adapter.send(&chat_id, inp).await.map(ReplayOutcome::Send) })
            });
            let mut intent = ChatIntent {
                kind: ChatIntentKind::Send,
                idempotency_key: key.clone(),
                text: Some(text.clone()),
                attachment_ids: attachment_ids.clone(),
                created_at: None,
                request: Some(req),
                replay,
            };
            self.ledger.begin(&r, intent.clone());
            if let Err(err) = self.ledger.persist_intent(&r, &mut intent).await {
                self.ledger.settle(&r, &key, IntentSettleOutcome::Known);
                release_attachments(self.host.as_ref(), &chat_id, &attachment_ids).await;
                return Err(HostChatControlError::new("persist_failed", err));
            }
            if let Some(created_at) = intent.created_at {
                self.ledger.update_pending_intent(&r, &key, |p| p.created_at = Some(created_at));
            }
            let mut send_inp = input;
            send_inp.saved_intent = Some(self.ledger.durable());
            match self.host.send(&chat_id, send_inp).await {
                Ok(receipt) => {
                    let _ignored = self.ledger.forget_saved(&r, &key).await;
                    self.ledger.settle(&r, &key, IntentSettleOutcome::Known);
                    clear_pending();
                    Ok(RemoteNewChatStarted { chat_id, receipt })
                }
                Err(err) => {
                    if is_outcome_unknown(&err) {
                        self.ledger.settle(&r, &key, IntentSettleOutcome::Unknown);
                        clear_pending();
                        self.memory.set_first_turn(
                            self.host.host_id(),
                            Some(FirstTurn { chat_id, key, signature }),
                        );
                    } else {
                        let _ignored = self.ledger.forget_saved(&r, &key).await;
                        self.ledger.settle(&r, &key, IntentSettleOutcome::Known);
                        release_attachments(self.host.as_ref(), &chat_id, &attachment_ids).await;
                    }
                    Err(err)
                }
            }
        }
        .await;
        self.set_starting(false);
        result
    }

    pub async fn retry_unresolved(&self) -> Result<String, HostChatControlError> {
        let turn = self
            .memory
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hosts
            .get(self.host.host_id())
            .and_then(|h| h.first_turn.clone());
        let Some(turn) = turn else {
            return Err(HostChatControlError::new("invalid", "Nothing is waiting to be retried."));
        };
        let r = ChatIntentRef::new(self.host.host_id(), &turn.chat_id);
        let Some(recorded) = self.ledger.unresolved(&r) else {
            return Err(HostChatControlError::new("invalid", "Nothing is waiting to be retried."));
        };
        if recorded.intent.idempotency_key != turn.key || recorded.retrying {
            return Err(HostChatControlError::new("invalid", "Nothing is waiting to be retried."));
        }
        self.guard(HostChatCapability::Send)?;
        let intent = recorded.intent;
        if !self.ledger.retry_allowed_at(intent.created_at) {
            return Err(HostChatControlError::new(
                "retry_expired",
                "The safe retry window has ended. Open the conversation on that computer to review delivery before dismissing this request.",
            ));
        }
        self.ledger.retrying(&r, &turn.key, true);
        if let Err(err) = self.ledger.validate_retry_intent(&r, &intent).await {
            self.ledger.retrying(&r, &turn.key, false);
            return Err(HostChatControlError::new("retry_expired", err));
        }
        if let Err(err) = self.guard(HostChatCapability::Send) {
            self.ledger.retrying(&r, &turn.key, false);
            return Err(err);
        }
        let mut send_inp = first_turn_input(intent.text.as_deref().unwrap_or(""), &turn.key, &intent.attachment_ids);
        send_inp.saved_intent = Some(self.ledger.durable());
        match self.host.send(&turn.chat_id, send_inp).await {
            Ok(_) => {
                let _ignored = self.ledger.forget_saved(&r, &turn.key).await;
                self.ledger.resolve(&r, &turn.key);
                Ok(turn.chat_id)
            }
            Err(err) => {
                if is_outcome_unknown(&err) {
                    self.ledger.retrying(&r, &turn.key, false);
                } else {
                    let _ignored = self.ledger.forget_saved(&r, &turn.key).await;
                    self.ledger.resolve(&r, &turn.key);
                    release_attachments(self.host.as_ref(), &turn.chat_id, &intent.attachment_ids).await;
                    let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    mem.hosts.entry(self.host.host_id().to_owned()).or_default().pending = Some(PendingChat {
                        signature: turn.signature,
                        key: mint_peer_idempotency_key(),
                        chat_id: Some(turn.chat_id),
                    });
                }
                Err(err)
            }
        }
    }

    pub async fn dismiss_unresolved(&self) -> Option<RemoteNewChatUnresolved> {
        let unresolved = Self::first_turn_from(self.host.host_id(), &self.memory, &self.ledger)?;
        let turn = self
            .memory
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hosts
            .get(self.host.host_id())
            .and_then(|h| h.first_turn.clone())?;
        let r = ChatIntentRef::new(self.host.host_id(), &turn.chat_id);
        let recorded = self.ledger.unresolved(&r);
        let _ignored = self.ledger.forget_saved(&r, &turn.key).await;
        self.ledger.resolve(&r, &turn.key);
        if let Some(rec) = recorded {
            release_attachments(self.host.as_ref(), &turn.chat_id, &rec.intent.attachment_ids).await;
        }
        Some(unresolved)
    }

    pub async fn create_workspace(
        &self,
        body: HostWorkspaceCreate,
    ) -> Result<HostCreatedWorkspace, HostChatControlError> {
        self.guard(HostChatCapability::CreateWorkspace)?;
        let intent_key = format!("workspace:{}", serde_json::to_string(&body).unwrap_or_default());
        let pending = {
            let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let st = mem.hosts.entry(self.host.host_id().to_owned()).or_default();
            st.intents
                .entry(intent_key.clone())
                .or_insert_with(|| PendingIntent { key: mint_peer_idempotency_key(), body: None })
                .clone()
        };
        match self.host.create_workspace(body, pending.key.clone()).await {
            Ok(ws) => {
                let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(st) = mem.hosts.get_mut(self.host.host_id())
                    && st.intents.get(&intent_key).is_some_and(|p| p.key == pending.key)
                {
                    st.intents.remove(&intent_key);
                }
                Ok(ws)
            }
            Err(err) => {
                if !is_outcome_unknown(&err) {
                    let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(st) = mem.hosts.get_mut(self.host.host_id())
                        && st.intents.get(&intent_key).is_some_and(|p| p.key == pending.key)
                    {
                        st.intents.remove(&intent_key);
                    }
                }
                Err(err)
            }
        }
    }

    pub async fn create_folder_workspace(
        &self,
        folder: &HostFolderChoice,
    ) -> Result<HostCreatedWorkspace, HostChatControlError> {
        self.guard(HostChatCapability::CreateWorkspace)?;
        self.guard(HostChatCapability::BrowseFolders)?;
        let intent_key = format!("folder:{}", folder.identity);
        let existing = self
            .memory
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hosts
            .get(self.host.host_id())
            .and_then(|st| st.intents.get(&intent_key).cloned());
        let pending = match existing {
            Some(p) => p,
            None => {
                let sel = self.host.select_folder(&folder.location).await?;
                let created = PendingIntent {
                    key: mint_peer_idempotency_key(),
                    body: Some(HostWorkspaceCreate::SelectedFolder { selection: sel.selection, name: None }),
                };
                let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                mem.hosts
                    .entry(self.host.host_id().to_owned())
                    .or_default()
                    .intents
                    .insert(intent_key.clone(), created.clone());
                created
            }
        };
        let Some(body) = pending.body.clone() else {
            return Err(HostChatControlError::new("invalid_intent", "Missing workspace creation payload."));
        };
        match self.host.create_workspace(body, pending.key.clone()).await {
            Ok(ws) => {
                let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(st) = mem.hosts.get_mut(self.host.host_id())
                    && st.intents.get(&intent_key).is_some_and(|p| p.key == pending.key)
                {
                    st.intents.remove(&intent_key);
                }
                Ok(ws)
            }
            Err(err) => {
                if !is_outcome_unknown(&err) {
                    let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(st) = mem.hosts.get_mut(self.host.host_id())
                        && st.intents.get(&intent_key).is_some_and(|p| p.key == pending.key)
                    {
                        st.intents.remove(&intent_key);
                    }
                }
                Err(err)
            }
        }
    }

    pub async fn open_bot_chat(&self, bot_id: &str) -> Result<String, HostChatControlError> {
        self.guard(HostChatCapability::BotChats)?;
        let intent_key = format!("bot:{bot_id}");
        let pending = {
            let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let st = mem.hosts.entry(self.host.host_id().to_owned()).or_default();
            st.intents
                .entry(intent_key.clone())
                .or_insert_with(|| PendingIntent { key: mint_peer_idempotency_key(), body: None })
                .clone()
        };
        match self.host.create_bot_chat(bot_id, pending.key.clone()).await {
            Ok(chat) => {
                let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(st) = mem.hosts.get_mut(self.host.host_id())
                    && st.intents.get(&intent_key).is_some_and(|p| p.key == pending.key)
                {
                    st.intents.remove(&intent_key);
                }
                Ok(chat.id)
            }
            Err(err) => {
                if !is_outcome_unknown(&err) {
                    let mut mem = self.memory.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(st) = mem.hosts.get_mut(self.host.host_id())
                        && st.intents.get(&intent_key).is_some_and(|p| p.key == pending.key)
                    {
                        st.intents.remove(&intent_key);
                    }
                }
                Err(err)
            }
        }
    }
}

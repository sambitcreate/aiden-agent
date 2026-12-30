//! The renderer-document chat mutations of `main/handlers/chat-renderer-mutations.ts`
//! (`appendMessage`) and the owner fences `chatApplicationService.create` puts around a new chat.
//!
//! A send is admitted in two steps, as the TS handler runs: [`RendererChatMutations::begin_append`]
//! parses and projects the whole envelope, checks the document's append-reconciliation fence,
//! takes the chat's turn lease and reserves its payload before anything is persisted; the returned
//! [`PendingRendererAppend::commit`] is the asynchronous persistence frame. Because the envelope is
//! projected at `begin_append`, a caller that changes its own values afterwards cannot change what
//! is saved.
//!
//! The document that asked is a [`RendererDocumentOwner`]. When storage cannot prove whether an
//! append or create crossed its durability barrier, the document is fenced from every further
//! create and append until it is replaced ([`RendererDocumentOwner::invalidate`]).
//!
//! Skill invocations are committed by the desktop's own skill path; this channel refuses an
//! envelope that names one rather than saving it without the skill.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_chats::append_commit::{append_chat_message_with_reconciliation, is_append_reconciliation_required_error};
use aiden_chats::renderer::chat_for_renderer;
use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreError, NewChat, TakeBackOptions};
use aiden_core::IdSource;
use aiden_json::{Object, Value};
use aiden_protocol::chat_message_contract::{AppendReconciliationFailureKind, append_reconciliation_failure_message};

use crate::admission::{ChatTurnAdmission, ChatTurnLease};
use crate::parse::append::ChatInputSource;
use crate::parse::{ParsedAttachment, ParsedAttachmentKind, ParsedChatAppend, parse_chat_append};

/// `ASSISTANT_WORKSPACE_ID`.
const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// The copy shown when a previous visual artifact could not be recovered before a send.
pub const UNRECOVERED_ARTIFACT_SEND_MESSAGE: &str =
    "A previous visual artifact could not be recovered. Delete this chat to discard it before sending another message.";

/// A refused renderer mutation, with the copy the renderer shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RendererChatError(pub String);

impl RendererChatError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    fn blocked() -> Self {
        Self::new(append_reconciliation_failure_message(AppendReconciliationFailureKind::Blocked))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Listener = Box<dyn FnOnce() + Send>;

/// `RendererDocumentOwner`: the document that sent a mutation. Invalidating it (a reload or a
/// closed window) runs its listeners once.
pub struct RendererDocumentOwner {
    document_id: String,
    destroyed: AtomicBool,
    next_listener: AtomicU64,
    listeners: Mutex<Vec<(u64, Listener)>>,
}

impl std::fmt::Debug for RendererDocumentOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RendererDocumentOwner")
            .field("document_id", &self.document_id)
            .field("destroyed", &self.is_destroyed())
            .finish_non_exhaustive()
    }
}

impl RendererDocumentOwner {
    /// A live document named `document_id`.
    pub fn new(document_id: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            document_id: document_id.into(),
            destroyed: AtomicBool::new(false),
            next_listener: AtomicU64::new(0),
            listeners: Mutex::new(Vec::new()),
        })
    }

    /// `owner.documentId`.
    pub fn document_id(&self) -> &str {
        &self.document_id
    }

    /// `owner.isDestroyed()`.
    pub fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }

    /// `owner.onInvalidated(listener)`: returns the id [`Self::remove_listener`] takes.
    pub fn on_invalidated(&self, listener: impl FnOnce() + Send + 'static) -> u64 {
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst);
        lock(&self.listeners).push((id, Box::new(listener)));
        id
    }

    /// The unsubscribe `onInvalidated` returns.
    pub fn remove_listener(&self, id: u64) {
        lock(&self.listeners).retain(|(listener, _)| *listener != id);
    }

    /// The document is gone: every listener runs once.
    pub fn invalidate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let listeners = std::mem::take(&mut *lock(&self.listeners));
        for (_, listener) in listeners {
            listener();
        }
    }
}

/// The chat store calls the renderer mutations make; [`ChatStore`] is the production store.
pub trait RendererChatStore: Send + Sync {
    /// `getWithImageReferences(id)`: the transaction-aware read.
    fn get_with_image_references(&self, id: &str) -> Result<Option<Object>, ChatStoreError>;
    /// `appendMessage(id, message, meta)`.
    fn append_message(&self, id: &str, message: &Value, meta: AppendMeta<'_>) -> Result<Object, ChatStoreError>;
    /// `create(input)`.
    fn create(&self, input: NewChat<'_>) -> Result<Object, ChatStoreError>;
    /// `removeTrailingUserMessage(id, messageId, options)`.
    fn remove_trailing_user_message(
        &self,
        id: &str,
        message_id: &str,
        options: TakeBackOptions<'_>,
    ) -> Result<Option<Object>, ChatStoreError>;
}

impl RendererChatStore for ChatStore {
    fn get_with_image_references(&self, id: &str) -> Result<Option<Object>, ChatStoreError> {
        ChatStore::get_with_image_references(self, id)
    }
    fn append_message(&self, id: &str, message: &Value, meta: AppendMeta<'_>) -> Result<Object, ChatStoreError> {
        ChatStore::append_message(self, id, message, meta)
    }
    fn create(&self, input: NewChat<'_>) -> Result<Object, ChatStoreError> {
        ChatStore::create(self, input)
    }
    fn remove_trailing_user_message(
        &self,
        id: &str,
        message_id: &str,
        options: TakeBackOptions<'_>,
    ) -> Result<Option<Object>, ChatStoreError> {
        ChatStore::remove_trailing_user_message(self, id, message_id, options)
    }
}

/// `unresolvedGuiArtifactMessage(chatId)`: the refusal copy while a staged artifact is unresolved.
pub type UnresolvedArtifactMessage = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// `artifactRecoveryMessage(unresolved, recoveredMessage)`.
pub type ArtifactRecoveryMessage = Arc<dyn Fn(&str, &str) -> String + Send + Sync>;
/// `chatHasGenerationOwnership(chatId)`.
pub type ChatGenerating = Arc<dyn Fn(&str) -> bool + Send + Sync>;
/// `configStore.getWorkspace(id) !== null`.
pub type WorkspaceExists = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// What [`RendererChatMutations`] needs.
pub struct RendererChatMutationDeps {
    /// The chat store.
    pub store: Arc<dyn RendererChatStore>,
    /// The process-wide turn admission.
    pub admission: ChatTurnAdmission,
    /// Mints the saved user message id.
    pub ids: Arc<dyn IdSource>,
    /// The staged-artifact send guard.
    pub unresolved_gui_artifact_message: UnresolvedArtifactMessage,
    /// Phrases the staged-artifact refusal.
    pub artifact_recovery_message: ArtifactRecoveryMessage,
    /// A chat the generation service already owns admits no append lease.
    pub chat_generating: ChatGenerating,
    /// Whether a workspace is configured.
    pub workspace_exists: WorkspaceExists,
}

/// `ParsedPublicChatCreate` as `chatApplicationService.create` takes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RendererChatCreate {
    /// The workspace the chat is created in.
    pub workspace_id: String,
    /// Its title.
    pub title: Option<String>,
    /// Its provider.
    pub provider_id: Option<String>,
    /// Its model.
    pub model: Option<String>,
}

/// The renderer chat mutations over the real store and turn admission.
pub struct RendererChatMutations {
    deps: RendererChatMutationDeps,
}

impl std::fmt::Debug for RendererChatMutations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RendererChatMutations").finish_non_exhaustive()
    }
}

fn mark_reconciliation_required(admission: &ChatTurnAdmission, owner: &Arc<RendererDocumentOwner>) {
    admission.mark_append_reconciliation_required(owner.document_id());
    let admission = admission.clone();
    let document_id = owner.document_id().to_owned();
    owner.on_invalidated(move || admission.clear_append_reconciliation_required(&document_id));
}

pub(crate) fn attachment_value(attachment: &ParsedAttachment) -> Value {
    let mut object = Object::new();
    object.insert("id", attachment.id.clone().into());
    object.insert("name", attachment.name.clone().into());
    object.insert("mimeType", attachment.mime_type.clone().into());
    object.insert(
        "kind",
        match attachment.kind {
            ParsedAttachmentKind::Image => "image",
            ParsedAttachmentKind::Text => "text",
            ParsedAttachmentKind::Document => "document",
        }
        .into(),
    );
    object.insert("size", attachment.size.into());
    if let Some(data) = &attachment.data {
        object.insert("data", data.clone().into());
    }
    if let Some(text) = &attachment.text {
        object.insert("text", text.clone().into());
    }
    Value::Object(object)
}

impl RendererChatMutations {
    /// `createRendererChatMutationHandlers(deps)`.
    pub fn new(deps: RendererChatMutationDeps) -> Self {
        Self { deps }
    }

    /// The synchronous half of `appendMessage(event, id, message, meta)`: parse and project the
    /// envelope, fence a document that needs append reconciliation, take the chat's turn and
    /// reserve its payload. Nothing is persisted until [`PendingRendererAppend::commit`].
    pub fn begin_append(
        &self,
        owner: &Arc<RendererDocumentOwner>,
        id: Option<&Value>,
        message: Option<&Value>,
        meta: Option<&Value>,
    ) -> Result<PendingRendererAppend<'_>, RendererChatError> {
        let parsed = parse_chat_append(id, message, meta).map_err(|error| RendererChatError::new(error.message))?;
        if owner.is_destroyed() {
            return Err(RendererChatError::new("Chat messages require the active application document."));
        }
        if self.deps.admission.requires_append_reconciliation(owner.document_id()) {
            return Err(RendererChatError::blocked());
        }
        if parsed.skill_reference.is_some() {
            return Err(RendererChatError::new("Skill invocations are not available from this channel."));
        }
        let generating = (self.deps.chat_generating)(&parsed.chat_id);
        let Some(lease) =
            self.deps.admission.try_begin(&parsed.chat_id, &parsed.turn_id, owner.document_id(), generating)
        else {
            return Err(RendererChatError::new(
                "Wait for the previous response to finish saving before sending again.",
            ));
        };
        // `turn.onReleased(owner.onInvalidated(turn.release))`.
        let listener = owner.on_invalidated({
            let lease = lease.clone();
            move || drop(lease.release())
        });
        let unsubscribe = {
            let owner = owner.clone();
            move || {
                owner.remove_listener(listener);
                Ok(())
            }
        };
        if let Err(error) = lease.on_released(unsubscribe) {
            drop(lease.release());
            return Err(RendererChatError::new(error.to_string()));
        }
        if let Err(error) = lease.reserve_append_payload(parsed.retained_bytes) {
            drop(lease.release());
            drop(lease.settle_async_work(false));
            return Err(RendererChatError::new(error.to_string()));
        }
        Ok(PendingRendererAppend { mutations: self, owner: owner.clone(), lease, parsed })
    }

    /// `chatApplicationService.create(input, owner)`: a new chat for a live document that is not
    /// fenced, in a configured non-Assistant workspace. An indeterminate create fences the document.
    pub fn create(
        &self,
        input: RendererChatCreate,
        owner: &Arc<RendererDocumentOwner>,
    ) -> Result<Object, RendererChatError> {
        let admission = &self.deps.admission;
        if admission.requires_append_reconciliation(owner.document_id()) {
            return Err(RendererChatError::blocked());
        }
        if input.workspace_id == ASSISTANT_WORKSPACE_ID {
            return Err(RendererChatError::new("Ordinary chat creation cannot create Aiden Assistant chats."));
        }
        if !(self.deps.workspace_exists)(&input.workspace_id) {
            return Err(RendererChatError::new("The selected workspace is no longer available."));
        }
        let assert_current = || {
            if owner.is_destroyed() {
                return Err(ChatStoreError::Refused("The renderer document is no longer active.".to_owned()));
            }
            if admission.requires_append_reconciliation(owner.document_id()) {
                return Err(ChatStoreError::Refused(RendererChatError::blocked().0));
            }
            Ok(())
        };
        let created = self.deps.store.create(NewChat {
            title: input.title,
            workspace_id: Some(input.workspace_id),
            provider_id: input.provider_id,
            model: input.model,
            assert_current: Some(&assert_current),
            ..NewChat::default()
        });
        match created {
            Ok(chat) => Ok(chat_for_renderer(&chat)),
            Err(ChatStoreError::ReconciliationRequired { .. }) => {
                mark_reconciliation_required(admission, owner);
                Err(RendererChatError::blocked())
            }
            Err(error) => Err(RendererChatError::new(error.to_string())),
        }
    }

    /// `takeBackUserMessage(event, id, messageId)`: takes an unanswered prompt out of a chat the
    /// document still shows. `None` when it is no longer the chat's last message.
    pub fn take_back_user_message(
        &self,
        owner: &Arc<RendererDocumentOwner>,
        chat_id: &str,
        message_id: &str,
    ) -> Result<Option<Object>, RendererChatError> {
        if owner.is_destroyed() {
            return Err(RendererChatError::new("Chat messages require the active application document."));
        }
        let is_current = || !owner.is_destroyed();
        let options = TakeBackOptions { reject_feature_owned: true, is_current: Some(&is_current) };
        self.deps
            .store
            .remove_trailing_user_message(chat_id, message_id, options)
            .map(|chat| chat.as_ref().map(chat_for_renderer))
            .map_err(|error| RendererChatError::new(error.to_string()))
    }
}

/// An admitted send whose payload is reserved and not yet saved.
#[derive(Debug)]
pub struct PendingRendererAppend<'a> {
    mutations: &'a RendererChatMutations,
    owner: Arc<RendererDocumentOwner>,
    lease: ChatTurnLease,
    parsed: ParsedChatAppend,
}

/// A saved append whose lease is still held for the generation handoff: what the desktop send path
/// needs from [`PendingRendererAppend::commit_leased`].
#[derive(Debug)]
pub struct AppendedChatFrame {
    /// The chat as the renderer sees it.
    pub chat: Object,
    /// The saved user message's id (`userMessageId`).
    pub message_id: String,
    /// The still-active append lease `chatTurnAdmission.handoff` consumes.
    pub lease: ChatTurnLease,
}

impl PendingRendererAppend<'_> {
    /// The asynchronous persistence frame of `appendMessage`: saves the projected envelope under
    /// the turn lease and returns the chat as the renderer sees it. A failed save releases the turn;
    /// a saved one stays leased for the generation handoff.
    pub fn commit(self) -> Result<Object, RendererChatError> {
        let mut appended = false;
        let mut message_id = String::new();
        let result = self.persist(&mut appended, &mut message_id);
        if !appended {
            drop(self.lease.release());
        }
        drop(self.lease.settle_async_work(false));
        result
    }

    /// The persistence frame for a send that starts generation next: the saved chat, its user
    /// message id, and the lease the caller hands to `chatTurnAdmission.handoff`. A failed save
    /// releases the turn, exactly as [`Self::commit`] does.
    pub fn commit_leased(self) -> Result<AppendedChatFrame, RendererChatError> {
        let mut appended = false;
        let mut message_id = String::new();
        match self.persist(&mut appended, &mut message_id) {
            Ok(chat) => {
                drop(self.lease.settle_async_work(false));
                let PendingRendererAppend { lease, .. } = self;
                Ok(AppendedChatFrame { chat, message_id, lease })
            }
            Err(error) => {
                drop(self.lease.release());
                drop(self.lease.settle_async_work(false));
                Err(error)
            }
        }
    }

    fn persist(&self, appended: &mut bool, message_id: &mut String) -> Result<Object, RendererChatError> {
        let deps = &self.mutations.deps;
        let parsed = &self.parsed;
        if let Some(unresolved) = (deps.unresolved_gui_artifact_message)(&parsed.chat_id) {
            return Err(RendererChatError::new((deps.artifact_recovery_message)(
                &unresolved,
                UNRECOVERED_ARTIFACT_SEND_MESSAGE,
            )));
        }
        if !self.lease.is_active() {
            return Err(RendererChatError::new("This message turn expired before it could be saved."));
        }
        let user_message_id = deps.ids.uuid();
        let mut message = Object::new();
        message.insert("id", user_message_id.clone().into());
        message.insert("role", "user".into());
        message.insert("content", parsed.content.clone().into());
        if let Some(model) = &parsed.message_model {
            message.insert("model", model.clone().into());
        }
        if let Some(attachments) = &parsed.attachments {
            message.insert("attachments", Value::Array(attachments.iter().map(attachment_value).collect()));
        }
        if let Some(elements) = &parsed.grabbed_elements
            && !elements.is_empty()
        {
            message.insert("grabbedElements", Value::Array(elements.iter().map(|e| e.to_aiden_value()).collect()));
        }
        if parsed.input_source == Some(ChatInputSource::Voice) {
            message.insert("inputSource", "voice".into());
        }
        let message = Value::Object(message);
        let lease = &self.lease;
        let is_current = || lease.is_active();
        let saved = append_chat_message_with_reconciliation(
            &user_message_id,
            || {
                deps.store.append_message(
                    &parsed.chat_id,
                    &message,
                    AppendMeta {
                        provider_id: parsed.provider_id.clone(),
                        model: parsed.meta_model.clone(),
                        auto_title: parsed.auto_title,
                        is_current: Some(&is_current),
                        reject_feature_owned: true,
                        ..AppendMeta::default()
                    },
                )
            },
            || deps.store.get_with_image_references(&parsed.chat_id),
        );
        match saved {
            Ok(chat) => {
                *appended = true;
                *message_id = user_message_id;
                Ok(chat_for_renderer(&chat))
            }
            Err(error) => {
                if is_append_reconciliation_required_error(&error) {
                    mark_reconciliation_required(&deps.admission, &self.owner);
                }
                Err(RendererChatError::new(error.to_string()))
            }
        }
    }
}

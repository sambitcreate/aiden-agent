//! `main/services/chat-first-message-commit.ts` `createFirstMessageCommitter`: the draft-to-durable
//! handoff of a chat's first message, independent of renderer navigation.
//!
//! One call admits the draft's turn ([`ChatTurnAdmission::try_begin`]), reserves its payload (and
//! its skill preparation), admits the target workspace(s), and saves the chat with its first user
//! message as one recoverable transaction ([`ChatStore::create_with_first_message`]) under a
//! private `firstMessageCommit` receipt (`turnId` + fingerprint). The durable receipt makes a
//! replay of the same draft return the saved chat without authorizing a second generation, and a
//! different message under the same draft identifier is refused.
//!
//! While the commit runs, a second identical call from the same document shares its outcome; a
//! completed receipt stays cached, with its append payload still charged, until the turn is handed
//! to generation, abandoned, or expires. When storage cannot prove whether the chat crossed its
//! durability barrier the document is fenced ([`FirstMessageCommitError::ReconciliationRequired`])
//! until it is replaced.
//!
//! The Rust store is synchronous, so a commit runs on the caller's thread; the TS promise sharing is
//! a condition variable other callers wait on.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use aiden_chats::application::{
    OwnedWorkspaceOperation, WorkspaceOperationDocumentOwner, WorkspaceOperationRegistry,
    admit_owned_workspace_operation,
};
use aiden_chats::store::{ChatStore, ChatStoreError, FirstMessageChat};
use aiden_json::{Object, Value};
use aiden_protocol::chat_message_contract::{AppendReconciliationFailureKind, append_reconciliation_failure_message};

use crate::admission::{ChatTurnAdmission, ChatTurnLease, PreparedSkillInvocation};
use crate::parse::ParsedChatFirstMessage;
use crate::parse::append::ChatInputSource;
use crate::renderer_mutations::{RendererDocumentOwner, attachment_value};

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A refused or failed first-message commit, with the copy the renderer shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FirstMessageCommitError {
    /// Any refusal or failure (`throw new Error(message)`).
    #[error("{0}")]
    Refused(String),
    /// `AppendReconciliationRequiredError`: storage could not prove whether the chat was saved, so
    /// the document is fenced until it is replaced.
    #[error("{}", append_reconciliation_failure_message(AppendReconciliationFailureKind::Current))]
    ReconciliationRequired,
}

impl FirstMessageCommitError {
    fn refused(message: impl Into<String>) -> Self {
        Self::Refused(message.into())
    }

    /// `isAppendReconciliationRequiredError(error)`.
    pub fn is_append_reconciliation_required(&self) -> bool {
        matches!(self, Self::ReconciliationRequired)
    }
}

/// The workspace flags the commit checks (`Pick<Workspace, "noWorkspace" | "managedWorktree" |
/// "scratch">`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FirstMessageWorkspace {
    /// `noWorkspace`: a private No workspace folder.
    pub no_workspace: bool,
    /// `managedWorktree`: a managed worktree workspace.
    pub managed_worktree: bool,
    /// `scratch`.
    pub scratch: bool,
}

/// `WorkspaceChatAssignment`: a private No workspace folder assigned before the first commit.
pub struct FirstMessageWorkspaceAssignment {
    /// The assigned workspace.
    pub workspace_id: String,
    release: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl std::fmt::Debug for FirstMessageWorkspaceAssignment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirstMessageWorkspaceAssignment").field("workspace_id", &self.workspace_id).finish()
    }
}

impl FirstMessageWorkspaceAssignment {
    /// An assignment of `workspace_id`; `release` runs once when the commit no longer needs it.
    pub fn new(workspace_id: impl Into<String>, release: impl FnOnce() + Send + 'static) -> Self {
        Self { workspace_id: workspace_id.into(), release: Mutex::new(Some(Box::new(release))) }
    }

    /// `assignment.release()`. Idempotent.
    pub fn release(&self) {
        let release = lock(&self.release).take();
        if let Some(release) = release {
            release();
        }
    }
}

/// What a skill selection needs to be resolved fresh and formatted for the saved user message
/// (`commitSkillInvocationForAppend`'s input).
#[derive(Debug, Clone, Copy)]
pub struct FirstMessageSkillRequest<'a> {
    /// Where the person selected the skill (the draft's workspace).
    pub selection_workspace_id: &'a str,
    /// The opaque invocation id.
    pub invocation_id: &'a str,
    /// The message text.
    pub content: &'a str,
    /// The message's attachments in their saved shape.
    pub attachments: &'a [Value],
    /// The workspace the chat is saved in (a private folder may differ from the selection's).
    pub workspace_id: &'a str,
    /// The saved user message id the prepared turn belongs to.
    pub user_message_id: &'a str,
}

/// `createFirstMessageCommitter`'s dependencies.
pub trait FirstMessageCommitDeps: Send + Sync {
    /// The chat store (`get` / `getWithImageReferences` / `createWithFirstMessage`).
    fn store(&self) -> &ChatStore;
    /// The process-wide turn admission (`beginTurn` and the reconciliation fence).
    fn admission(&self) -> &ChatTurnAdmission;
    /// The workspace operation registry (`admitWorkspace`).
    fn workspace_operations(&self) -> &Arc<WorkspaceOperationRegistry>;
    /// `getWorkspace(workspaceId)`: `None` when the workspace is gone.
    fn get_workspace(&self, workspace_id: &str) -> Result<Option<FirstMessageWorkspace>, String>;
    /// `prepareWorkspace(sourceWorkspaceId)`: a main-owned private folder for a No workspace chat.
    fn prepare_workspace(&self, _source_workspace_id: &str) -> Result<Option<FirstMessageWorkspaceAssignment>, String> {
        Ok(None)
    }
    /// `releaseUnusedWorkspace(workspaceId)`: removes an assigned folder no chat ended up owning.
    fn release_unused_workspace(&self, _workspace_id: &str) {}
    /// `resolveSkill` + `prepareSkillInvocationForAppend`: the skill resolved fresh in the
    /// selection's workspace and formatted for the saved message.
    fn prepare_skill(&self, request: &FirstMessageSkillRequest<'_>) -> Result<PreparedSkillInvocation, String>;
    /// `reportSkillUsed`: the skill turn's message was saved.
    fn skill_committed(&self, _prepared: &PreparedSkillInvocation) {}
    /// `reportAnalyticsEvent(event, props)`.
    fn report_analytics(&self, event: &str, props: Object);
    /// `randomUUID()` for the saved user message.
    fn new_message_id(&self) -> String {
        aiden_core::IdSource::uuid(&aiden_core::RandomIds)
    }
}

/// A completed first send: the saved chat and, when this call holds the turn, its lease for the
/// generation handoff.
#[derive(Debug)]
pub struct FirstMessageCommitted {
    /// The saved chat.
    pub chat: Object,
    /// The turn's lease (absent for a replay of a chat saved earlier: it starts no generation).
    pub lease: Option<ChatTurnLease>,
}

impl FirstMessageCommitted {
    /// The saved user message id.
    pub fn user_message_id(&self) -> Option<&str> {
        self.chat
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| messages.first())
            .and_then(|message| message.get("id"))
            .and_then(Value::as_str)
    }
}

type Outcome = Result<Arc<FirstMessageCommitted>, FirstMessageCommitError>;

struct PendingCommit {
    owner_id: String,
    fingerprint: String,
    outcome: Mutex<Option<Outcome>>,
    settled: Condvar,
}

impl PendingCommit {
    fn wait(&self) -> Outcome {
        let mut outcome = lock(&self.outcome);
        loop {
            if let Some(outcome) = outcome.as_ref() {
                return outcome.clone();
            }
            outcome = self.settled.wait(outcome).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn settle(&self, value: Outcome) {
        *lock(&self.outcome) = Some(value);
        self.settled.notify_all();
    }
}

/// The renderer document as a workspace operation owner.
struct OwnerRef(Arc<RendererDocumentOwner>);

impl WorkspaceOperationDocumentOwner for OwnerRef {
    fn is_destroyed(&self) -> bool {
        self.0.is_destroyed()
    }

    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let id = self.0.on_invalidated(listener);
        let owner = Arc::clone(&self.0);
        Box::new(move || owner.remove_listener(id))
    }
}

/// `createHash("sha256").update(JSON.stringify(input))`: the parsed envelope, in field order.
pub fn first_message_fingerprint(input: &ParsedChatFirstMessage) -> String {
    let append = &input.append;
    let mut record = Object::new();
    record.insert("chatId", append.chat_id.as_str().into());
    record.insert("turnId", append.turn_id.as_str().into());
    record.insert("workspaceId", input.workspace_id.as_str().into());
    if let Some(title) = &input.title {
        record.insert("title", title.as_str().into());
    }
    if input.ephemeral {
        record.insert("ephemeral", true.into());
    }
    if let Some(provider) = &append.provider_id {
        record.insert("providerId", provider.as_str().into());
    }
    if let Some(model) = &append.meta_model {
        record.insert("metaModel", model.as_str().into());
    }
    if let Some(model) = &append.message_model {
        record.insert("messageModel", model.as_str().into());
    }
    if let Some(level) = input.thinking_level {
        record.insert("thinkingLevel", level.as_str().into());
    }
    record.insert("content", append.content.as_str().into());
    if let Some(attachments) = &append.attachments {
        record.insert("attachments", Value::Array(attachments.iter().map(attachment_value).collect()));
    }
    if let Some(elements) = &append.grabbed_elements {
        record.insert("grabbedElements", Value::Array(elements.iter().map(|e| e.to_aiden_value()).collect()));
    }
    if let Some(skill) = &append.skill_reference {
        record.insert("skillReference", skill.invocation_id.as_str().into());
    }
    if let Some(ChatInputSource::Voice) = append.input_source {
        record.insert("inputSource", "voice".into());
    }
    record.insert("retainedBytes", input.retained_bytes.into());
    aiden_fs::sha256::sha256_hex(aiden_json::to_string(&Value::Object(record)).as_bytes())
}

/// `createFirstMessageCommitter(deps)`.
pub struct FirstMessageCommitter<D: FirstMessageCommitDeps> {
    deps: Arc<D>,
    /// Entries live only as long as the bounded turn lease. Their append payload reservation stays
    /// charged while the completed receipt is cached, so sends that never hand off to generation
    /// cannot bypass the memory budget.
    pending: Arc<Mutex<HashMap<String, Arc<PendingCommit>>>>,
}

impl<D: FirstMessageCommitDeps> std::fmt::Debug for FirstMessageCommitter<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirstMessageCommitter").field("pending", &lock(&self.pending).len()).finish_non_exhaustive()
    }
}

impl<D: FirstMessageCommitDeps + 'static> FirstMessageCommitter<D> {
    /// A committer over `deps`.
    pub fn new(deps: Arc<D>) -> Self {
        Self { deps, pending: Arc::default() }
    }

    /// The dependencies.
    pub fn deps(&self) -> &Arc<D> {
        &self.deps
    }

    /// Commits `input` for `owner`.
    pub fn commit(&self, input: &ParsedChatFirstMessage, owner: &Arc<RendererDocumentOwner>) -> Outcome {
        self.commit_with_skill_workspace(input, owner, None)
    }

    /// Commits `input` for `owner`; a skill selection resolves in `skill_workspace_id` (the draft's
    /// source workspace when the chat is saved in a new worktree).
    pub fn commit_with_skill_workspace(
        &self,
        input: &ParsedChatFirstMessage,
        owner: &Arc<RendererDocumentOwner>,
        skill_workspace_id: Option<&str>,
    ) -> Outcome {
        if input.worktree.is_some() {
            return Err(FirstMessageCommitError::refused(
                "A first message in a new worktree needs the worktree commit path.",
            ));
        }
        if owner.is_destroyed() {
            return Err(FirstMessageCommitError::refused("The renderer document is no longer active."));
        }
        let admission = self.deps.admission();
        if admission.requires_append_reconciliation(owner.document_id()) {
            return Err(FirstMessageCommitError::refused(append_reconciliation_failure_message(
                AppendReconciliationFailureKind::Blocked,
            )));
        }
        let fingerprint = first_message_fingerprint(input);
        let chat_id = input.append.chat_id.clone();
        let entry = {
            let mut pending = lock(&self.pending);
            if let Some(in_flight) = pending.get(&chat_id).cloned() {
                if in_flight.owner_id != owner.document_id() || in_flight.fingerprint != fingerprint {
                    return Err(FirstMessageCommitError::refused("This draft is already sending a different message."));
                }
                drop(pending);
                return in_flight.wait();
            }
            let Some(turn) = admission.try_begin(&chat_id, &input.append.turn_id, owner.document_id(), false) else {
                return Err(FirstMessageCommitError::refused(
                    "Wait for the previous response to finish saving before sending again.",
                ));
            };
            // `turn.onReleased(owner.onInvalidated(turn.release))`.
            let releasing = turn.clone();
            let listener = owner.on_invalidated(move || drop(releasing.release()));
            let unsubscribe = Arc::clone(owner);
            drop(turn.on_released(move || {
                unsubscribe.remove_listener(listener);
                Ok(())
            }));
            let reserved = turn.reserve_append_payload(input.retained_bytes).and_then(|()| {
                if input.append.skill_reference.is_some() { turn.reserve_skill_preparation() } else { Ok(()) }
            });
            if let Err(error) = reserved {
                drop(turn.release());
                drop(turn.settle_async_work(false));
                return Err(FirstMessageCommitError::refused(error.to_string()));
            }
            let entry = Arc::new(PendingCommit {
                owner_id: owner.document_id().to_owned(),
                fingerprint: fingerprint.clone(),
                outcome: Mutex::new(None),
                settled: Condvar::new(),
            });
            pending.insert(chat_id.clone(), Arc::clone(&entry));
            let registry = Arc::clone(&self.pending);
            let mine = Arc::clone(&entry);
            let removing = chat_id.clone();
            drop(pending);
            drop(turn.on_released(move || {
                let mut pending = lock(&registry);
                if pending.get(&removing).is_some_and(|current| Arc::ptr_eq(current, &mine)) {
                    pending.remove(&removing);
                }
                Ok(())
            }));
            (entry, turn)
        };
        let (entry, turn) = entry;
        let outcome = self.run(input, owner, &turn, &fingerprint, skill_workspace_id);
        entry.settle(outcome.clone());
        outcome
    }

    fn run(
        &self,
        input: &ParsedChatFirstMessage,
        owner: &Arc<RendererDocumentOwner>,
        turn: &ChatTurnLease,
        fingerprint: &str,
        skill_workspace_id: Option<&str>,
    ) -> Outcome {
        let deps = &self.deps;
        let work_settled = Arc::new(AtomicBool::new(false));
        let workspaces: Arc<Mutex<Vec<Arc<OwnedWorkspaceOperation>>>> = Arc::default();
        let owner_ref = OwnerRef(Arc::clone(owner));
        let admit = |id: &str| {
            let admitted = Arc::new(admit_owned_workspace_operation(deps.workspace_operations(), &owner_ref, id));
            lock(&workspaces).push(Arc::clone(&admitted));
            let aborting = turn.clone();
            let listener = admitted.on_abort(move || drop(aborting.release()));
            let held = Arc::clone(&admitted);
            let settled = Arc::clone(&work_settled);
            let settling = turn.clone();
            drop(turn.on_released(move || {
                held.remove_abort_listener(listener);
                // Revocation must drain an in-flight store write before the owning workspace may
                // be deleted or repurposed.
                if settled.load(Ordering::SeqCst) {
                    held.release();
                    drop(settling.settle_async_work(false));
                }
                Ok(())
            }));
            if admitted.aborted() {
                drop(turn.release());
            }
        };
        let mut committed = false;
        let mut preserve_workspace = false;
        let mut workspace_id = input.workspace_id.clone();
        let mut assignment: Option<FirstMessageWorkspaceAssignment> = None;
        let result = (|| -> Outcome {
            admit(&input.workspace_id);
            let is_current =
                || turn.is_active() && !owner.is_destroyed() && lock(&workspaces).iter().all(|w| !w.aborted());
            let assert_current = || -> Result<(), FirstMessageCommitError> {
                if !is_current() {
                    return Err(FirstMessageCommitError::refused(
                        "The workspace or message turn changed before the chat could be saved.",
                    ));
                }
                if deps.admission().requires_append_reconciliation(owner.document_id()) {
                    return Err(FirstMessageCommitError::refused(append_reconciliation_failure_message(
                        AppendReconciliationFailureKind::Blocked,
                    )));
                }
                Ok(())
            };
            let existing = deps
                .store()
                .get_with_image_references(&input.append.chat_id)
                .map_err(|e| FirstMessageCommitError::refused(e.to_string()))?;
            assert_current()?;
            if let Some(existing) = existing {
                let receipt = existing.get("firstMessageCommit");
                let same = receipt.and_then(|r| r.get("turnId")).and_then(Value::as_str)
                    == Some(input.append.turn_id.as_str())
                    && receipt.and_then(|r| r.get("fingerprint")).and_then(Value::as_str) == Some(fingerprint);
                if !same {
                    return Err(FirstMessageCommitError::refused(
                        "This draft identifier has already been used for a different message.",
                    ));
                }
                // A replay after the original lease settled confirms delivery but must not
                // authorize a second generation for the same user message.
                return Ok(Arc::new(FirstMessageCommitted { chat: existing, lease: None }));
            }
            let target = deps
                .get_workspace(&input.workspace_id)
                .map_err(FirstMessageCommitError::Refused)?
                .ok_or_else(|| FirstMessageCommitError::refused("The selected workspace is no longer available."))?;
            if input.ephemeral && !target.no_workspace {
                return Err(FirstMessageCommitError::refused("Temporary chats can only start in No workspace."));
            }
            assert_current()?;
            assignment = deps.prepare_workspace(&input.workspace_id).map_err(FirstMessageCommitError::Refused)?;
            workspace_id = assignment.as_ref().map_or_else(|| input.workspace_id.clone(), |a| a.workspace_id.clone());
            if workspace_id != input.workspace_id {
                admit(&workspace_id);
            }
            assert_current()?;
            let user_message_id = deps.new_message_id();
            let attachments: Vec<Value> =
                input.append.attachments.iter().flatten().map(attachment_value).collect::<Vec<_>>();
            let append = |provenance: Option<&aiden_shared::skill_provenance::SkillProvenanceV1>| -> Outcome {
                let mut message = Object::new();
                message.insert("id", user_message_id.as_str().into());
                message.insert("content", input.append.content.as_str().into());
                if let Some(model) = &input.append.message_model {
                    message.insert("model", model.as_str().into());
                }
                if input.append.attachments.is_some() {
                    message.insert("attachments", Value::Array(attachments.clone()));
                }
                if let Some(provenance) = provenance {
                    message.insert(
                        "skill",
                        aiden_json::json!({ "version": 1, "name": provenance.name, "source": provenance.source }),
                    );
                }
                if let Some(ChatInputSource::Voice) = input.append.input_source {
                    message.insert("inputSource", "voice".into());
                }
                if let Some(elements) = &input.append.grabbed_elements
                    && !elements.is_empty()
                {
                    message
                        .insert("grabbedElements", Value::Array(elements.iter().map(|e| e.to_aiden_value()).collect()));
                }
                let fence = || -> Result<(), ChatStoreError> {
                    assert_current().map_err(|error| ChatStoreError::Refused(error.to_string()))
                };
                let chat = deps.store().create_with_first_message(FirstMessageChat {
                    id: input.append.chat_id.clone(),
                    title: input.title.clone(),
                    workspace_id: workspace_id.clone(),
                    ephemeral: input.ephemeral,
                    provider_id: input.append.provider_id.clone(),
                    model: input.append.meta_model.clone(),
                    thinking_level: input.thinking_level.map(|level| level.as_str().to_owned()),
                    turn_id: input.append.turn_id.clone(),
                    fingerprint: fingerprint.to_owned(),
                    message: Value::Object(message),
                    assert_current: &fence,
                });
                match chat {
                    Ok(chat) => Ok(Arc::new(FirstMessageCommitted { chat, lease: Some(turn.clone()) })),
                    Err(ChatStoreError::ReconciliationRequired { .. }) => {
                        Err(FirstMessageCommitError::ReconciliationRequired)
                    }
                    Err(error) => Err(FirstMessageCommitError::refused(error.to_string())),
                }
            };
            let chat = if let Some(skill) = &input.append.skill_reference {
                // Skills remain bound to the workspace where the person selected them; the
                // prepared turn belongs to the new private folder/worktree.
                let prepared = deps
                    .prepare_skill(&FirstMessageSkillRequest {
                        selection_workspace_id: skill_workspace_id.unwrap_or(&input.workspace_id),
                        invocation_id: &skill.invocation_id,
                        content: &input.append.content,
                        attachments: &attachments,
                        workspace_id: &workspace_id,
                        user_message_id: &user_message_id,
                    })
                    .map_err(FirstMessageCommitError::Refused)?;
                if !is_current() {
                    return Err(FirstMessageCommitError::refused(
                        "This message turn expired before it could be saved.",
                    ));
                }
                turn.prepare_skill_invocation(prepared.clone())
                    .map_err(|error| FirstMessageCommitError::refused(error.to_string()))?;
                let chat = append(Some(&prepared.provenance))?;
                deps.skill_committed(&prepared);
                chat
            } else {
                append(None)?
            };
            committed = true;
            let mut props = Object::new();
            props.insert(
                "workspace_kind",
                aiden_analytics::feature_reports::analytics_workspace_kind(
                    target.no_workspace,
                    target.managed_worktree,
                    target.scratch,
                )
                .into(),
            );
            deps.report_analytics("chat_created", props);
            if let Some(elements) = &input.append.grabbed_elements
                && !elements.is_empty()
            {
                let mut grab_props = Object::new();
                grab_props.insert("count_bucket", aiden_analytics::ids::count_bucket(elements.len() as f64).into());
                grab_props
                    .insert("with_screenshot", elements.iter().any(|e| e.thumbnail_attachment_id.is_some()).into());
                deps.report_analytics("browser_grab_sent", grab_props);
            }
            Ok(chat)
        })();
        let result = match result {
            Err(FirstMessageCommitError::ReconciliationRequired) => {
                preserve_workspace = true;
                deps.admission().mark_append_reconciliation_required(owner.document_id());
                let admission = deps.admission().clone();
                let document_id = owner.document_id().to_owned();
                owner.on_invalidated(move || admission.clear_append_reconciliation_required(&document_id));
                Err(FirstMessageCommitError::ReconciliationRequired)
            }
            other => other,
        };
        // `finally`
        work_settled.store(true, Ordering::SeqCst);
        if !committed {
            drop(turn.release());
        }
        if !turn.is_active() {
            for workspace in lock(&workspaces).iter() {
                workspace.release();
            }
        }
        if !committed && !preserve_workspace && workspace_id != input.workspace_id {
            // The release implementation checks for a durable owner before removal.
            deps.release_unused_workspace(&workspace_id);
        }
        if !preserve_workspace && let Some(assignment) = &assignment {
            assignment.release();
        }
        // A successful receipt remains pending until handoff/abandon/expiry. Keep its payload
        // capacity reserved for exactly that same lifetime.
        drop(turn.settle_async_work(committed && turn.is_active()));
        result
    }
}

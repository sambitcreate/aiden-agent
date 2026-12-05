//! New-agent drafts: renderer-only chats until their first message commits
//! (TS `renderer/lib/chat-draft.ts`).
//!
//! The TS module keeps module-global maps and defers view-release checks to a microtask; here a
//! [`ChatDrafts`] registry owns the state and [`ChatDrafts::flush`] runs the deferred checks.

pub mod git_memory;

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use aiden_core::{Clock, IdSource};
use indexmap::IndexMap;

pub use git_memory::{ChatDraftGitMemory, ChatDraftGitMode};
use git_memory::{read_chat_draft_git_memory, remember_chat_draft_git_memory};

use crate::storage::KeyValueStorage;

/// TS `ChatDraftWorktree`: nothing touches disk until the first send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatDraftWorktree {
    /// Local branch, remote-tracking branch, or `HEAD`.
    pub base_ref: String,
    /// Fetch the base from its upstream remote first.
    pub from_origin: bool,
    /// Explicit branch name; `None` is Auto.
    pub branch_name: Option<String>,
}

/// The draft's chat (TS `Chat` subset a draft uses).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftChat {
    /// Chat id.
    pub id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Title.
    pub title: String,
    /// Created (epoch ms).
    pub created_at: i64,
    /// Updated (epoch ms).
    pub updated_at: i64,
    /// A temporary chat.
    pub ephemeral: bool,
}

/// TS `ChatDraft`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatDraft {
    /// The chat.
    pub chat: DraftChat,
    /// The first message is being saved.
    pub sending: bool,
    /// One-shot composer seed.
    pub initial_text: Option<String>,
    /// The composer holds text or attachments.
    pub has_content: bool,
    /// This checkout or a new worktree.
    pub git_mode: ChatDraftGitMode,
    /// New-worktree settings.
    pub worktree: Option<ChatDraftWorktree>,
}

/// TS `FirstMessageWorktreeRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstMessageWorktreeRequest {
    /// The workspace the worktree comes from.
    pub source_workspace_id: String,
    /// Base.
    pub base_ref: String,
    /// From origin.
    pub from_origin: bool,
    /// Explicit branch.
    pub branch_name: Option<String>,
    /// The draft id, so a retry never creates a second worktree.
    pub idempotency_key: String,
}

/// Draft errors (TS messages).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DraftError {
    /// The id is taken.
    #[error("This draft already exists.")]
    AlreadyExists,
    /// Edits wait while the first message saves.
    #[error("Wait for the first message to finish saving.")]
    WaitForSave,
    /// A second send.
    #[error("This draft is already being sent.")]
    AlreadySending,
    /// No base.
    #[error("Choose a base branch for the new worktree.")]
    ChooseBase,
    /// No workspace.
    #[error("Choose a workspace for the new worktree.")]
    ChooseWorkspace,
}

/// Things a draft touches outside itself (composer draft store, design element chips).
pub trait ChatDraftHost {
    /// TS `discardComposerDraft`.
    fn discard_composer_draft(&self, id: &str);
    /// TS `loadComposerDraft(id).text`.
    fn composer_draft_text(&self, id: &str) -> String;
    /// TS `clearDesignElementChips`.
    fn clear_design_element_chips(&self, id: &str);
}

/// Options for [`ChatDrafts::create`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateDraftOptions {
    /// Explicit id (else a new safe UUID).
    pub id: Option<String>,
    /// One-shot seed.
    pub initial_text: Option<String>,
    /// Explicit git mode.
    pub git_mode: Option<ChatDraftGitMode>,
    /// Explicit worktree settings.
    pub worktree: Option<ChatDraftWorktree>,
    /// A temporary chat.
    pub ephemeral: bool,
}

/// A view's hold on a draft; release it with [`ChatDrafts::release`] (idempotent).
#[derive(Debug)]
pub struct DraftRetain {
    id: Option<String>,
}

#[derive(Debug, Clone)]
struct ClosedDraft {
    workspace_id: String,
    git_mode: ChatDraftGitMode,
    ephemeral: bool,
}

/// Closed-empty drafts remembered for Back.
pub const CLOSED_EMPTY_DRAFT_LIMIT: usize = 32;

/// Listener handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ListenerId(u64);

type Listener = Box<dyn FnMut()>;

/// The draft registry.
pub struct ChatDrafts {
    drafts: IndexMap<String, ChatDraft>,
    owners: BTreeMap<String, u32>,
    closed_empty: IndexMap<String, ClosedDraft>,
    listeners: Vec<(ListenerId, Listener)>,
    focus_requests: BTreeSet<String>,
    focus_listeners: BTreeMap<String, Vec<(ListenerId, Listener)>>,
    next_listener: u64,
    snapshot: Option<Rc<[ChatDraft]>>,
    deferred: Vec<String>,
    host: Box<dyn ChatDraftHost>,
    storage: Option<Rc<dyn KeyValueStorage>>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    is_safe_id: Box<dyn Fn(&str) -> bool>,
}

impl std::fmt::Debug for ChatDrafts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatDrafts").field("drafts", &self.drafts).field("owners", &self.owners).finish_non_exhaustive()
    }
}

impl ChatDrafts {
    /// A registry. `is_safe_id` is TS `isSafeSubagentIdentifier` (new ids are drawn until safe).
    pub fn new(
        host: Box<dyn ChatDraftHost>,
        storage: Option<Rc<dyn KeyValueStorage>>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
        is_safe_id: impl Fn(&str) -> bool + 'static,
    ) -> Self {
        Self {
            drafts: IndexMap::new(),
            owners: BTreeMap::new(),
            closed_empty: IndexMap::new(),
            listeners: Vec::new(),
            focus_requests: BTreeSet::new(),
            focus_listeners: BTreeMap::new(),
            next_listener: 0,
            snapshot: None,
            deferred: Vec::new(),
            host,
            storage,
            clock,
            ids,
            is_safe_id: Box::new(is_safe_id),
        }
    }

    fn storage(&self) -> Option<&dyn KeyValueStorage> {
        self.storage.as_deref()
    }

    fn notify(&mut self) {
        self.snapshot = None;
        for (_, listener) in &mut self.listeners {
            listener();
        }
    }

    fn listener_id(&mut self) -> ListenerId {
        self.next_listener += 1;
        ListenerId(self.next_listener)
    }

    /// TS `subscribeChatDrafts`.
    pub fn subscribe(&mut self, listener: impl FnMut() + 'static) -> ListenerId {
        let id = self.listener_id();
        self.listeners.push((id, Box::new(listener)));
        id
    }

    /// Remove a [`Self::subscribe`] listener.
    pub fn unsubscribe(&mut self, id: ListenerId) {
        self.listeners.retain(|(existing, _)| *existing != id);
    }

    /// TS `getChatDraft`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&ChatDraft> {
        self.drafts.get(id)
    }

    /// TS `listChatDrafts`: oldest first; the same `Rc` between changes.
    pub fn list(&mut self) -> Rc<[ChatDraft]> {
        if let Some(snapshot) = &self.snapshot {
            return Rc::clone(snapshot);
        }
        let snapshot: Rc<[ChatDraft]> = self.drafts.values().cloned().collect();
        self.snapshot = Some(Rc::clone(&snapshot));
        snapshot
    }

    fn new_chat_uuid(&self) -> String {
        loop {
            let id = self.ids.uuid();
            if (self.is_safe_id)(&id) {
                return id;
            }
        }
    }

    fn remembered_git_state(
        &self,
        workspace_id: &str,
        git_mode: Option<ChatDraftGitMode>,
        fallback: Option<ChatDraftWorktree>,
    ) -> (ChatDraftGitMode, Option<ChatDraftWorktree>) {
        let memory = read_chat_draft_git_memory(workspace_id, self.storage());
        let worktree = fallback.or_else(|| {
            memory.base_ref.clone().map(|base_ref| ChatDraftWorktree {
                base_ref,
                from_origin: memory.from_origin.unwrap_or(false),
                branch_name: None,
            })
        });
        (git_mode.unwrap_or(memory.git_mode), worktree)
    }

    /// TS `createChatDraft`.
    ///
    /// # Errors
    /// [`DraftError::AlreadyExists`] for a live id.
    pub fn create(&mut self, workspace_id: &str, options: CreateDraftOptions) -> Result<ChatDraft, DraftError> {
        let id = options.id.clone().unwrap_or_else(|| self.new_chat_uuid());
        if self.drafts.contains_key(&id) {
            return Err(DraftError::AlreadyExists);
        }
        self.closed_empty.shift_remove(&id);
        let superseded: Vec<String> = self
            .drafts
            .iter()
            .filter(|(previous, draft)| !self.owners.contains_key(*previous) && !draft.sending && !draft.has_content)
            .map(|(previous, _)| previous.clone())
            .collect();
        for previous in superseded {
            self.drafts.shift_remove(&previous);
            self.focus_requests.remove(&previous);
            self.host.discard_composer_draft(&previous);
        }
        let now = self.clock.now_ms();
        let (git_mode, worktree) = self.remembered_git_state(workspace_id, options.git_mode, options.worktree);
        let draft = ChatDraft {
            chat: DraftChat {
                id: id.clone(),
                workspace_id: workspace_id.to_owned(),
                title: "New agent".to_owned(),
                created_at: now,
                updated_at: now,
                ephemeral: options.ephemeral,
            },
            sending: false,
            has_content: options.initial_text.as_deref().is_some_and(|t| !t.trim().is_empty()),
            initial_text: options.initial_text.filter(|t| !t.is_empty()),
            git_mode,
            worktree,
        };
        self.drafts.insert(id, draft.clone());
        self.notify();
        Ok(draft)
    }

    /// TS `reopenClosedChatDraft`: an empty draft whose view closed reopens blank at its id.
    pub fn reopen_closed(&mut self, id: &str) -> Option<ChatDraft> {
        if self.drafts.contains_key(id) {
            return None;
        }
        let closed = self.closed_empty.get(id)?.clone();
        self.create(
            &closed.workspace_id,
            CreateDraftOptions {
                id: Some(id.to_owned()),
                git_mode: Some(closed.git_mode),
                ephemeral: closed.ephemeral,
                ..CreateDraftOptions::default()
            },
        )
        .ok()
    }

    fn settable(&self, id: &str) -> Result<&ChatDraft, DraftError> {
        self.drafts.get(id).filter(|d| !d.sending).ok_or(DraftError::WaitForSave)
    }

    /// TS `updateChatDraft` (workspace and title).
    ///
    /// # Errors
    /// [`DraftError::WaitForSave`] while sending or for an unknown id.
    pub fn update(&mut self, id: &str, workspace_id: Option<&str>, title: Option<&str>) -> Result<(), DraftError> {
        let mut draft = self.settable(id)?.clone();
        if let Some(workspace) = workspace_id.filter(|w| *w != draft.chat.workspace_id) {
            let (git_mode, worktree) = self.remembered_git_state(workspace, None, None);
            draft.git_mode = git_mode;
            draft.worktree = worktree;
        }
        if let Some(workspace) = workspace_id {
            draft.chat.workspace_id = workspace.to_owned();
        }
        if let Some(title) = title {
            draft.chat.title = title.to_owned();
        }
        self.drafts.insert(id.to_owned(), draft);
        self.notify();
        Ok(())
    }

    fn remember_git_state(&self, draft: &ChatDraft) {
        if draft.chat.workspace_id.is_empty() {
            return;
        }
        let memory = ChatDraftGitMemory {
            git_mode: draft.git_mode,
            base_ref: draft.worktree.as_ref().map(|w| w.base_ref.clone()),
            from_origin: draft.worktree.as_ref().map(|w| w.from_origin),
        };
        remember_chat_draft_git_memory(&draft.chat.workspace_id, &memory, self.storage());
    }

    /// TS `setChatDraftGitMode`.
    ///
    /// # Errors
    /// [`DraftError::WaitForSave`].
    pub fn set_git_mode(&mut self, id: &str, git_mode: ChatDraftGitMode) -> Result<(), DraftError> {
        let draft = self.settable(id)?;
        if draft.git_mode == git_mode {
            return Ok(());
        }
        let next = ChatDraft { git_mode, ..draft.clone() };
        self.remember_git_state(&next);
        self.drafts.insert(id.to_owned(), next);
        self.notify();
        Ok(())
    }

    /// TS `updateChatDraftWorktree`. `branch_name: Some(None)` (or blank) goes back to Auto;
    /// `None` keeps the current name.
    ///
    /// # Errors
    /// [`DraftError::WaitForSave`], or [`DraftError::ChooseBase`] without a base.
    pub fn update_worktree(
        &mut self,
        id: &str,
        base_ref: Option<&str>,
        from_origin: Option<bool>,
        branch_name: Option<Option<&str>>,
    ) -> Result<(), DraftError> {
        let draft = self.settable(id)?;
        let current = draft.worktree.as_ref();
        let base_ref = base_ref
            .map(str::to_owned)
            .or_else(|| current.map(|w| w.base_ref.clone()))
            .ok_or(DraftError::ChooseBase)?;
        let branch_name = match branch_name {
            Some(name) => name.map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned),
            None => current.and_then(|w| w.branch_name.clone()),
        };
        let worktree = ChatDraftWorktree {
            base_ref,
            from_origin: from_origin.or_else(|| current.map(|w| w.from_origin)).unwrap_or(false),
            branch_name,
        };
        let next = ChatDraft { worktree: Some(worktree), ..draft.clone() };
        self.remember_git_state(&next);
        self.drafts.insert(id.to_owned(), next);
        self.notify();
        Ok(())
    }

    /// TS `setChatDraftHasContent`.
    pub fn set_has_content(&mut self, id: &str, has_content: bool) {
        let Some(draft) = self.drafts.get_mut(id).filter(|d| d.has_content != has_content) else { return };
        draft.has_content = has_content;
        self.notify();
    }

    /// TS `findReusableChatDraft`: an open, empty, idle, non-temporary draft in the workspace.
    #[must_use]
    pub fn find_reusable(&self, workspace_id: &str) -> Option<&ChatDraft> {
        self.drafts.iter().find_map(|(id, d)| {
            (d.chat.workspace_id == workspace_id
                && !d.chat.ephemeral
                && !d.sending
                && !d.has_content
                && self.owners.contains_key(id))
            .then_some(d)
        })
    }

    /// TS `requestChatDraftComposerFocus`.
    pub fn request_composer_focus(&mut self, id: &str) {
        match self.focus_listeners.get_mut(id).filter(|l| !l.is_empty()) {
            Some(listeners) => {
                for (_, focus) in listeners.iter_mut() {
                    focus();
                }
            }
            None => {
                self.focus_requests.insert(id.to_owned());
            }
        }
    }

    /// TS `subscribeChatDraftComposerFocus`: a pending request is taken once.
    pub fn subscribe_composer_focus(&mut self, id: &str, mut focus: impl FnMut() + 'static) -> ListenerId {
        let listener = self.listener_id();
        if self.focus_requests.remove(id) {
            focus();
        }
        self.focus_listeners.entry(id.to_owned()).or_default().push((listener, Box::new(focus)));
        listener
    }

    /// Remove a focus listener.
    pub fn unsubscribe_composer_focus(&mut self, id: &str, listener: ListenerId) {
        if let Some(listeners) = self.focus_listeners.get_mut(id) {
            listeners.retain(|(existing, _)| *existing != listener);
            if listeners.is_empty() {
                self.focus_listeners.remove(id);
            }
        }
    }

    /// TS `beginChatDraftSend`.
    ///
    /// # Errors
    /// [`DraftError::AlreadySending`] for a sending or unknown draft.
    pub fn begin_send(&mut self, id: &str) -> Result<ChatDraft, DraftError> {
        let draft = self.drafts.get_mut(id).filter(|d| !d.sending).ok_or(DraftError::AlreadySending)?;
        let submitted = draft.clone();
        draft.sending = true;
        self.notify();
        Ok(submitted)
    }

    /// TS `finishChatDraftSend`.
    pub fn finish_send(&mut self, id: &str, committed: bool) {
        let Some(draft) = self.drafts.get_mut(id) else { return };
        if committed || (!self.owners.contains_key(id) && !draft.has_content) {
            self.drafts.shift_remove(id);
        } else {
            draft.sending = false;
        }
        self.notify();
    }

    /// TS `chatDraftWorktreeRequest`.
    ///
    /// # Errors
    /// Without a base or a workspace in worktree mode.
    pub fn worktree_request(draft: &ChatDraft) -> Result<Option<FirstMessageWorktreeRequest>, DraftError> {
        if draft.git_mode != ChatDraftGitMode::Worktree {
            return Ok(None);
        }
        let worktree = draft.worktree.as_ref().ok_or(DraftError::ChooseBase)?;
        if draft.chat.workspace_id.is_empty() {
            return Err(DraftError::ChooseWorkspace);
        }
        Ok(Some(FirstMessageWorktreeRequest {
            source_workspace_id: draft.chat.workspace_id.clone(),
            base_ref: worktree.base_ref.clone(),
            from_origin: worktree.from_origin,
            branch_name: worktree.branch_name.clone(),
            idempotency_key: draft.chat.id.clone(),
        }))
    }

    /// TS `discardChatDraft`.
    pub fn discard(&mut self, id: &str) {
        if self.drafts.get(id).is_some_and(|d| d.sending) {
            return;
        }
        self.focus_requests.remove(id);
        if self.drafts.shift_remove(id).is_some() {
            self.host.discard_composer_draft(id);
            self.host.clear_design_element_chips(id);
            self.notify();
        }
    }

    /// TS `retainChatDraft`: a view holds the draft.
    pub fn retain(&mut self, id: &str) -> DraftRetain {
        if !self.drafts.contains_key(id) {
            return DraftRetain { id: None };
        }
        *self.owners.entry(id.to_owned()).or_insert(0) += 1;
        DraftRetain { id: Some(id.to_owned()) }
    }

    /// Release a hold; the disposal check runs at the next [`Self::flush`] so a view that
    /// re-acquires the draft meanwhile keeps it.
    pub fn release(&mut self, retain: &mut DraftRetain) {
        let Some(id) = retain.id.take() else { return };
        match self.owners.get(&id).copied().unwrap_or(1).saturating_sub(1) {
            0 => {
                self.owners.remove(&id);
            }
            count => {
                self.owners.insert(id.clone(), count);
            }
        }
        self.deferred.push(id);
    }

    /// Run the deferred release checks (TS microtasks).
    pub fn flush(&mut self) {
        for id in std::mem::take(&mut self.deferred) {
            if self.owners.contains_key(&id) {
                continue;
            }
            let draft = self.drafts.get(&id).cloned();
            if !draft.as_ref().is_some_and(|d| d.has_content) {
                if let Some(draft) = draft.filter(|d| !d.sending && !d.chat.workspace_id.is_empty()) {
                    self.remember_closed_empty(&draft);
                }
                self.discard(&id);
                continue;
            }
            if let Some(draft) = draft
                && draft.initial_text.is_some()
                && !self.host.composer_draft_text(&id).is_empty()
            {
                self.drafts.insert(id, ChatDraft { initial_text: None, ..draft });
                self.notify();
            }
        }
    }

    fn remember_closed_empty(&mut self, draft: &ChatDraft) {
        self.closed_empty.shift_remove(&draft.chat.id);
        self.closed_empty.insert(
            draft.chat.id.clone(),
            ClosedDraft {
                workspace_id: draft.chat.workspace_id.clone(),
                git_mode: draft.git_mode,
                ephemeral: draft.chat.ephemeral,
            },
        );
        if self.closed_empty.len() > CLOSED_EMPTY_DRAFT_LIMIT {
            self.closed_empty.shift_remove_index(0);
        }
    }
}

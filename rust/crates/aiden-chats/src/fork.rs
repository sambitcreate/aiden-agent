//! `main/services/chat-fork-service.ts`: creates forks for every surface. One copy runs at a
//! time, the source stays idle while it is copied, and dependent records (the model journal)
//! are prepared before the fork becomes visible.
//!
//! Visual artifacts are v0.4 (`chat-fork-html-artifacts`); their copy preparation is not part of
//! this service yet.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_core::{IdSource, RandomIds};
use aiden_json::{Object, Value};

use crate::contracts::chat_surface;
use crate::store::{ChatStore, ChatStoreError, CopyForkSummary, CopyVisibleHistory, DEFAULT_WORKSPACE_ID};

/// `ASSISTANT_WORKSPACE_ID`.
const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// Marks a store error whose target may be durable even though the call failed.
const RECONCILIATION_MARKER: &str = "AIDEN_FORK_RECONCILIATION_REQUIRED: ";

/// `ChatForkErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatForkErrorCode {
    /// Another copy runs, or the source is busy.
    Busy,
    /// The chat no longer exists.
    NotFound,
    /// The cut names a message that is not in the chat.
    MessageNotFound,
    /// The chat, the cut or the destination cannot be copied.
    Ineligible,
    /// The copy would exceed the visible-history limits.
    TooLarge,
    /// A dependency reports the copy cannot run now.
    Unavailable,
    /// Continue in a new chat: the destination workspace's own folder is gone too.
    FolderMissing,
}

/// `ChatForkError`: the code lets Remote map the failure to an HTTP status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatForkError {
    /// Why the fork could not be created.
    pub code: ChatForkErrorCode,
    /// Safe to show.
    pub message: String,
}

impl ChatForkError {
    /// A failure with `code` and `message`.
    pub fn new(code: ChatForkErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// Whether the failed copy may nevertheless have installed its target.
    pub fn is_reconciliation_required(&self) -> bool {
        self.message.starts_with(RECONCILIATION_MARKER)
    }
}

impl std::fmt::Display for ChatForkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message.strip_prefix(RECONCILIATION_MARKER).unwrap_or(&self.message))
    }
}

impl std::error::Error for ChatForkError {}

/// A caller's hold on a workspace while the fork is created.
pub trait WorkspaceHold {
    /// Whether the workspace changed under the hold.
    fn is_aborted(&self) -> bool;
    /// Release the hold.
    fn release(&self);
}

/// What differs between the desktop window and a paired Remote device.
pub trait ChatForkCaller {
    /// Hold a destination workspace while the fork is created.
    fn admit_workspace(&self, workspace_id: &str) -> Result<Box<dyn WorkspaceHold + '_>, ChatForkError>;
    /// Throw when the caller may no longer create the fork.
    fn assert_current(&self) -> Result<(), ChatForkError> {
        Ok(())
    }
    /// Throw when the source no longer matches what the caller saw. Runs under the copy lock.
    fn assert_source(&self, source: &Object) -> Result<(), ChatForkError> {
        let _ = source;
        Ok(())
    }
    /// Throw to refuse the prepared fork before it is installed.
    fn assert_installable(&self, chat: &Object) -> Result<(), ChatForkError> {
        let _ = chat;
        Ok(())
    }
    /// Whether the caller can copy a Bot chat (`copyBotChat` present).
    fn can_copy_bot_chat(&self) -> bool {
        false
    }
    /// Copy a Bot chat. Without it Bot chats cannot be forked.
    fn copy_bot_chat(&self, source: &Object, request: &ChatForkRequest<'_>) -> Option<Object> {
        let _ = (source, request);
        None
    }
}

/// A fresh hidden home prepared for a No workspace copy.
#[derive(Default)]
pub struct WorkspaceAssignment {
    /// The workspace the new chat lands in.
    pub workspace_id: String,
    /// Release the assignment (never the committed chat).
    pub release: Option<Box<dyn Fn()>>,
}

/// `ChatForkRequest`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChatForkRequest<'a> {
    /// The chat to fork.
    pub chat_id: &'a str,
    /// Where to cut. Without it the whole visible history is copied.
    pub fork_at: Option<(&'a str, &'a str)>,
    /// Start the fork with a pending summary of what followed the cut.
    pub summary: Option<ForkSummaryRequest<'a>>,
    /// Continue a chat whose workspace folder is gone in another workspace.
    pub continue_in: Option<&'a str>,
}

/// A pending fork summary's focus instructions.
#[derive(Debug, Clone, Copy, Default)]
pub struct ForkSummaryRequest<'a> {
    /// The person's focus for the summary.
    pub instructions: Option<&'a str>,
}

/// `ChatForkJournal.forkChat` input.
pub struct ForkJournalInput<'a> {
    /// The copied chat.
    pub source_chat_id: &'a str,
    /// The new chat.
    pub target_chat_id: &'a str,
    /// The new chat's `createdAt`.
    pub target_created_at: f64,
    /// `(source message id, copied message id)` in order.
    pub messages: &'a [(String, String)],
    /// The fork's copied messages.
    pub visible: &'a [Value],
}

/// `ChatForkJournal`: carries the model-side journal to the fork.
pub trait ChatForkJournal {
    /// Seed the target's journal; `Ok(false)` when the journal cannot prove the boundary.
    fn fork_chat(&self, input: &ForkJournalInput<'_>) -> Result<bool, String>;
    /// Drop a partly prepared target's journal.
    fn delete_chat(&self, chat_id: &str) -> Result<(), String>;
}

/// `ChatForkServiceDependencies`.
pub trait ChatForkDeps {
    /// The chat store.
    fn store(&self) -> &ChatStore;
    /// Hold the source still for the copy; `None` while it is busy.
    fn begin_chat_copy(&self, chat_id: &str) -> Option<Box<dyn Fn() + '_>>;
    /// Whether a workspace still exists.
    fn workspace_exists(&self, workspace_id: &str) -> Result<bool, ChatForkError>;
    /// Whether `workspace_folder_missing` is available (`workspaceFolderMissing !== undefined`).
    fn supports_continue(&self) -> bool {
        false
    }
    /// A fresh hidden home for No workspace copies; named workspaces keep their id.
    fn prepare_workspace(&self, source_workspace_id: &str) -> Result<Option<WorkspaceAssignment>, ChatForkError> {
        let _ = source_workspace_id;
        Ok(None)
    }
    /// Release only an unowned hidden home; never discard a possibly committed copy.
    fn release_unused_workspace(&self, workspace_id: &str) -> Result<(), ChatForkError> {
        let _ = workspace_id;
        Ok(())
    }
    /// Whether a workspace's folder is checked and gone.
    fn workspace_folder_missing(&self, workspace_id: &str) -> Option<bool> {
        let _ = workspace_id;
        None
    }
    /// Why the chat cannot be copied yet, such as an unrecovered visual artifact.
    fn blocked_reason(&self, chat_id: &str) -> Result<Option<String>, ChatForkError> {
        let _ = chat_id;
        Ok(None)
    }
    /// Whether `start_summary` is available.
    fn supports_summaries(&self) -> bool {
        false
    }
    /// Begin summarizing a fork whose summary is pending.
    fn start_summary(&self, chat_id: &str) {
        let _ = chat_id;
    }
    /// Tell every surface a new chat exists.
    fn published(&self, chat: &Object) {
        let _ = chat;
    }
    /// The journal could not be carried; the fork still works.
    fn report_degraded(&self, error: &str) {
        let _ = error;
    }
    /// A caller-chosen id for the new chat.
    fn new_chat_id(&self) -> Option<String> {
        None
    }
    /// The journal to carry.
    fn journal(&self) -> Option<&dyn ChatForkJournal> {
        None
    }
    /// Whether the host's turns read only the journal.
    fn journal_required(&self) -> bool {
        false
    }
}

/// Where Continue in a new chat cuts: after the newest assistant reply that answers an earlier
/// prompt. `None` when there is nothing to continue yet.
pub fn continue_in_new_chat_fork_point(messages: &[Value]) -> Option<String> {
    let mut reply: Option<String> = None;
    for message in messages.iter().rev() {
        let role = message.get("role").and_then(Value::as_str);
        if reply.is_none() {
            if role == Some("assistant") {
                reply = message.get("id").and_then(Value::as_str).map(str::to_owned);
            }
        } else if role == Some("user") {
            return reply;
        }
    }
    None
}

/// A copy/fork service over [`ChatForkDeps`].
pub struct ChatForkService<'d, D: ChatForkDeps + ?Sized> {
    deps: &'d D,
    active: AtomicBool,
}

impl<'d, D: ChatForkDeps + ?Sized> ChatForkService<'d, D> {
    /// A service over `deps`.
    pub fn new(deps: &'d D) -> Self {
        Self { deps, active: AtomicBool::new(false) }
    }

    /// `supportsSummaries`.
    pub fn supports_summaries(&self) -> bool {
        self.deps.supports_summaries()
    }

    /// `supportsContinue`.
    pub fn supports_continue(&self) -> bool {
        self.deps.supports_continue()
    }

    /// `fork(request, caller)`.
    pub fn fork(&self, request: &ChatForkRequest<'_>, caller: &dyn ChatForkCaller) -> Result<Object, ChatForkError> {
        if request.continue_in.is_some() && (request.fork_at.is_some() || request.summary.is_some()) {
            return Err(ChatForkError::new(
                ChatForkErrorCode::Ineligible,
                "Continuing in a new chat takes the whole conversation.",
            ));
        }
        if request.continue_in.is_some() && !self.supports_continue() {
            return Err(ChatForkError::new(
                ChatForkErrorCode::Unavailable,
                "Continuing in a new chat is unavailable here.",
            ));
        }
        if request.summary.is_some() && !self.deps.supports_summaries() {
            return Err(ChatForkError::new(ChatForkErrorCode::Unavailable, "Fork with summary is unavailable here."));
        }
        if self.active.swap(true, Ordering::SeqCst) {
            return Err(ChatForkError::new(ChatForkErrorCode::Busy, "Another chat copy is already in progress."));
        }
        let result = self.fork_inner(request, caller);
        self.active.store(false, Ordering::SeqCst);
        result
    }

    fn fork_inner(&self, request: &ChatForkRequest<'_>, caller: &dyn ChatForkCaller) -> Result<Object, ChatForkError> {
        let finish_copy = self.deps.begin_chat_copy(request.chat_id).ok_or_else(|| {
            ChatForkError::new(
                ChatForkErrorCode::Busy,
                "Finish the current response or approval before copying this chat.",
            )
        })?;
        let result = self.fork_held(request, caller);
        finish_copy();
        result
    }

    fn fork_held(&self, request: &ChatForkRequest<'_>, caller: &dyn ChatForkCaller) -> Result<Object, ChatForkError> {
        let store = self.deps.store();
        let source = store
            .get(request.chat_id)
            .map_err(|error| ChatForkError::new(ChatForkErrorCode::Unavailable, error.to_string()))?
            .ok_or_else(|| ChatForkError::new(ChatForkErrorCode::NotFound, "The chat is no longer available."))?;
        caller.assert_source(&source)?;
        // Surface refusal precedes the artifact check so an owned chat reports
        // "ineligible", not a recoverable "unavailable".
        let surface = chat_surface(&source);
        if !matches!(surface, "regular" | "bot" | "assistant") {
            return Err(ChatForkError::new(
                ChatForkErrorCode::Ineligible,
                "This chat belongs to another Aiden feature and cannot be copied.",
            ));
        }
        if let Some(blocked) = self.deps.blocked_reason(request.chat_id)? {
            return Err(ChatForkError::new(ChatForkErrorCode::Unavailable, blocked));
        }

        if source.get("botId").is_some() {
            // A Bot chat runs in its Bot's own home, never a workspace folder.
            if request.continue_in.is_some() {
                return Err(ChatForkError::new(
                    ChatForkErrorCode::Ineligible,
                    "Bot chats cannot be continued in another workspace.",
                ));
            }
            if !caller.can_copy_bot_chat() {
                return Err(ChatForkError::new(ChatForkErrorCode::NotFound, "The chat is no longer available."));
            }
            let copied = caller
                .copy_bot_chat(&source, request)
                .ok_or_else(|| ChatForkError::new(ChatForkErrorCode::NotFound, "The chat is no longer available."))?;
            self.deps.published(&copied);
            return Ok(copied);
        }

        let workspace_id = source
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_WORKSPACE_ID)
            .to_owned();
        if workspace_id == ASSISTANT_WORKSPACE_ID {
            return Err(ChatForkError::new(
                ChatForkErrorCode::Ineligible,
                "Assistant chats cannot be copied into the main chat surface.",
            ));
        }
        let destination_workspace_id = request.continue_in.map(str::to_owned).unwrap_or_else(|| workspace_id.clone());
        if let Some(destination) = request.continue_in {
            if destination == ASSISTANT_WORKSPACE_ID {
                return Err(ChatForkError::new(
                    ChatForkErrorCode::Ineligible,
                    "Chats cannot be continued in the Assistant.",
                ));
            }
            if destination == workspace_id {
                return Err(ChatForkError::new(
                    ChatForkErrorCode::Ineligible,
                    "Choose another workspace to continue in.",
                ));
            }
        }
        let (fork_at, summary) = if request.continue_in.is_some() {
            let messages = source.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
            let message_id = continue_in_new_chat_fork_point(&messages).ok_or_else(|| {
                ChatForkError::new(
                    ChatForkErrorCode::Ineligible,
                    "There is nothing to continue yet. Start a new chat instead.",
                )
            })?;
            (Some((message_id, "after".to_owned())), None)
        } else {
            (request.fork_at.map(|(message, position)| (message.to_owned(), position.to_owned())), request.summary)
        };
        let fork_at_ref = fork_at.as_ref().map(|(message, position)| (message.as_str(), position.as_str()));

        let admission = caller.admit_workspace(&workspace_id)?;
        // Everything below is inside the try so a refused destination still releases the
        // source hold.
        let destination_admission: RefCell<Option<Box<dyn WorkspaceHold + '_>>> = RefCell::new(None);
        let target_admission: RefCell<Option<Box<dyn WorkspaceHold + '_>>> = RefCell::new(None);
        let mut target_workspace_id = destination_workspace_id.clone();
        let mut preserve_target = false;
        let mut uncertain = false;
        let mut assignment: Option<WorkspaceAssignment> = None;
        let result = (|| -> Result<Object, ChatForkError> {
            if destination_workspace_id != workspace_id {
                *destination_admission.borrow_mut() = Some(caller.admit_workspace(&destination_workspace_id)?);
            }
            let assert_current = || {
                if admission.is_aborted()
                    || destination_admission.borrow().as_ref().is_some_and(|hold| hold.is_aborted())
                    || target_admission.borrow().as_ref().is_some_and(|hold| hold.is_aborted())
                {
                    return Err(ChatForkError::new(
                        ChatForkErrorCode::Busy,
                        "The workspace changed before the chat was copied.",
                    ));
                }
                caller.assert_current()
            };
            if !self.deps.workspace_exists(&workspace_id)? {
                return Err(ChatForkError::new(
                    ChatForkErrorCode::Unavailable,
                    "The chat workspace is no longer available.",
                ));
            }
            if request.continue_in.is_some() {
                let folder_missing = |workspace: &str| self.deps.workspace_folder_missing(workspace).unwrap_or(false);
                // A chat whose folder is still there keeps working where it is.
                if !folder_missing(&workspace_id) {
                    return Err(ChatForkError::new(
                        ChatForkErrorCode::Ineligible,
                        "This chat's folder is available, so send in this chat.",
                    ));
                }
                if !self.deps.workspace_exists(&destination_workspace_id)? {
                    return Err(ChatForkError::new(
                        ChatForkErrorCode::NotFound,
                        "That workspace is no longer available.",
                    ));
                }
                if folder_missing(&destination_workspace_id) {
                    return Err(ChatForkError::new(
                        ChatForkErrorCode::FolderMissing,
                        "That workspace's folder is missing too. Choose another workspace.",
                    ));
                }
            }
            assert_current()?;
            assignment = self.deps.prepare_workspace(&destination_workspace_id)?;
            if let Some(prepared) = assignment.as_ref() {
                target_workspace_id = prepared.workspace_id.clone();
            }
            if target_workspace_id != workspace_id && target_workspace_id != destination_workspace_id {
                *target_admission.borrow_mut() = Some(caller.admit_workspace(&target_workspace_id)?);
            }
            assert_current()?;
            let copied = self.copy_regular(
                &source,
                &workspace_id,
                &target_workspace_id,
                fork_at_ref,
                summary,
                caller,
                &assert_current,
            )?;
            preserve_target = true;
            self.deps.published(&copied);
            Ok(copied)
        })();
        if let Err(error) = &result
            && error.is_reconciliation_required()
        {
            // The target may be durable even though its index could not be reconciled.
            preserve_target = true;
            uncertain = true;
        }
        if let Some(hold) = target_admission.into_inner() {
            hold.release();
        }
        if let Some(hold) = destination_admission.into_inner() {
            hold.release();
        }
        admission.release();
        if !preserve_target
            && target_workspace_id != destination_workspace_id
            && let Err(error) = self.deps.release_unused_workspace(&target_workspace_id)
        {
            self.deps.report_degraded(&error.to_string());
        }
        if !uncertain
            && let Some(assignment) = assignment
            && let Some(release) = assignment.release
        {
            release();
        }
        result
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the TS private method's inputs")]
    fn copy_regular(
        &self,
        source: &Object,
        workspace_id: &str,
        target_workspace_id: &str,
        fork_at: Option<(&str, &str)>,
        summary: Option<ForkSummaryRequest<'_>>,
        caller: &dyn ChatForkCaller,
        assert_current: &dyn Fn() -> Result<(), ChatForkError>,
    ) -> Result<Object, ChatForkError> {
        let target_chat_id = self.deps.new_chat_id().unwrap_or_else(|| RandomIds.uuid());
        let preparation: RefCell<Option<ChatForkError>> = RefCell::new(None);
        let journal_forked = Cell::new(false);
        let source_id = source.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let before_install = |chat: &Object, source_message_ids: &[String]| {
            if let Err(error) = caller.assert_installable(chat) {
                let message = error.message.clone();
                *preparation.borrow_mut() = Some(error);
                return Err(ChatStoreError::Refused(message));
            }
            let Some(journal) = self.deps.journal() else { return Ok(()) };
            let copied_id = chat.get("id").and_then(Value::as_str).unwrap_or_default();
            let created_at = chat.get("createdAt").and_then(Value::as_f64).unwrap_or_default();
            let messages: Vec<(String, String)> = source_message_ids
                .iter()
                .enumerate()
                .map(|(index, source_id)| {
                    let id = chat
                        .get("messages")
                        .and_then(Value::as_array)
                        .and_then(|messages| messages.get(index))
                        .and_then(|message| message.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    (source_id.clone(), id.to_owned())
                })
                .collect();
            let visible = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
            let input = ForkJournalInput {
                source_chat_id: &source_id,
                target_chat_id: copied_id,
                target_created_at: created_at,
                messages: &messages,
                visible: &visible,
            };
            match journal.fork_chat(&input) {
                Ok(true) => journal_forked.set(true),
                Ok(false) => {
                    journal_forked.set(false);
                    if self.deps.journal_required() {
                        let error = ChatForkError::new(
                            ChatForkErrorCode::Unavailable,
                            "Aiden could not prepare the fork's history.",
                        );
                        let message = error.message.clone();
                        *preparation.borrow_mut() = Some(error);
                        return Err(ChatStoreError::Refused(message));
                    }
                }
                Err(error) => {
                    if self.deps.journal_required() {
                        // A seed write may have landed before it failed.
                        journal_forked.set(true);
                        let error = ChatForkError::new(
                            ChatForkErrorCode::Unavailable,
                            "Aiden could not prepare the fork's history.",
                        );
                        let message = error.message.clone();
                        *preparation.borrow_mut() = Some(error);
                        return Err(ChatStoreError::Refused(message));
                    }
                    self.deps.report_degraded(&error);
                }
            }
            Ok(())
        };
        let abort = || {
            assert_current().map_err(|error| {
                let message = error.message.clone();
                *preparation.borrow_mut() = Some(error);
                ChatStoreError::Refused(message)
            })
        };
        let assert_source =
            |source: &Object| caller.assert_source(source).map_err(|error| ChatStoreError::Refused(error.message));
        let copied = self.deps.store().copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &source_id,
            target_chat_id: Some(&target_chat_id),
            target_workspace_id: Some(target_workspace_id),
            expected_workspace_id: Some(workspace_id),
            fork_at,
            fork_summary: summary.map(|summary| CopyForkSummary { instructions: summary.instructions }),
            assert_current: Some(&abort),
            assert_source: Some(&assert_source),
            before_install: Some(&before_install),
            ..Default::default()
        });
        let copied = match copied {
            Ok(copied) => copied,
            Err(error) => {
                if !matches!(error, ChatStoreError::ReconciliationRequired { .. })
                    && journal_forked.get()
                    && let Some(journal) = self.deps.journal()
                {
                    drop(journal.delete_chat(&target_chat_id));
                }
                if let Some(prepared) = preparation.into_inner() {
                    return Err(prepared);
                }
                if !matches!(error, ChatStoreError::ReconciliationRequired { .. }) {
                    return Err(map_store_error(error, source, fork_at));
                }
                return Err(ChatForkError::new(
                    ChatForkErrorCode::Unavailable,
                    format!("{RECONCILIATION_MARKER}{error}"),
                ));
            }
        };
        let copied_id = copied.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let summary_pending = copied
            .get("forkedFrom")
            .and_then(|lineage| lineage.get("summary"))
            .and_then(|summary| summary.get("state"))
            .and_then(Value::as_str)
            == Some("pending");
        if summary_pending {
            self.deps.start_summary(&copied_id);
        }
        Ok(copied)
    }
}

/// Map a store refusal onto the fork codes a Remote client acts on.
fn map_store_error(error: ChatStoreError, source: &Object, fork_at: Option<(&str, &str)>) -> ChatForkError {
    let message = error.to_string();
    let cut_exists = fork_at.is_some_and(|(message_id, _)| {
        source.get("messages").and_then(Value::as_array).is_some_and(|messages| {
            messages.iter().any(|message| message.get("id").and_then(Value::as_str) == Some(message_id))
        })
    });
    let code = if message.contains("completed assistant turn") || message.contains("your messages") {
        if cut_exists { ChatForkErrorCode::Ineligible } else { ChatForkErrorCode::MessageNotFound }
    } else if message.contains("Nothing comes before")
        || message.contains("no user message")
        || message.contains("Only a fork")
        || message.contains("Nothing happened after")
    {
        ChatForkErrorCode::Ineligible
    } else if message.contains("too large") || message.contains("too many messages") {
        ChatForkErrorCode::TooLarge
    } else {
        ChatForkErrorCode::Unavailable
    };
    ChatForkError::new(code, message)
}

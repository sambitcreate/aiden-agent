//! Design-mode ports and cross-window refusal coordination for [`super::ChatApplicationService`].
//!
//! `aiden-chats` stays headless and free of any dependency on `aiden-design-canvas`; concrete
//! canvas stores, grant registries, consent cards, and style watchers plug in through these
//! traits. [`DesignRefusedWorkspaces`] and [`recover_deleted_chat_canvas`] live here so both
//! `ChatApplicationService` and `aiden-design-canvas` share the exact cross-window move-commit
//! barrier and crash-recovery protocol without a cyclic dependency.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};

use aiden_json::Object;

use super::{AppResult, ChatMutationOptions, Release, persisted_chat_workspace_id};

/// `DESIGN_MODE_UNAVAILABLE_MESSAGE`: refused when turning design mode on for a chat whose
/// workspace has neither a folder nor `noWorkspace`.
pub const DESIGN_MODE_UNAVAILABLE_MESSAGE: &str = "Design mode is available in project chats only.";

/// `REFUSED_DESIGN_MOVE_ERROR`: refused when attaching/moving a chat out of a workspace whose
/// open Design canvas currently holds unpersisted refused edits.
pub const REFUSED_DESIGN_MOVE_ERROR: &str =
    "Resolve or discard the unsaved Design canvas error before moving this chat.";

/// `DesignChatCleanupScope`: what a chat cleanup takes off the workspace's design canvas:
/// - `Comments`: the chat's comments and view, before a delete commits;
/// - `All`: also its claim, `namedFor` marks and artifact frames, after a delete commits;
/// - `Move`: `All`, plus an empty page made for the chat, for a chat moving away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignChatCleanupScope {
    /// Only the chat's comments and view (pre-delete pass).
    Comments,
    /// Comments, view, page claim, `namedFor` marks, and artifact frames (post-delete pass).
    All,
    /// `All`, plus deleting an empty page made for the chat when other pages remain.
    Move,
}

/// `Pick<DesignChatCleanup, "forgetChat">`: removes a deleted or moved chat's state from its
/// workspace's design canvas without removing the workspace's canvas itself.
pub trait DesignChatCleanup: Send + Sync {
    /// Takes `chat_id` off `workspace_id`'s canvas according to `scope`, and drops its view of it.
    fn forget_chat(&self, chat_id: &str, workspace_id: &str, scope: DesignChatCleanupScope) -> AppResult<()>;
}

/// Dependencies for [`recover_deleted_chat_canvas`]: the two-pass canvas recovery around startup
/// roll-forward of a crash-interrupted chat deletion.
pub trait DeletedChatCanvasRecovery: Send + Sync {
    /// Reads the chat's metadata before `remove`; `Ok(None)` when the crash happened after the
    /// chat-store delete already committed.
    fn get_meta(&self, chat_id: &str) -> AppResult<Option<Object>>;
    /// Removes the chat record.
    fn remove(&self, chat_id: &str) -> AppResult<()>;
    /// Canvas cleanup port.
    fn cleanup(&self) -> &dyn DesignChatCleanup;
    /// Every workspace id that has a canvas file (`DesignCanvasStore.workspaceIds`).
    fn workspace_ids(&self) -> AppResult<Vec<String>>;
    /// Reports a post-remove cleanup error without failing the recovery.
    fn on_error(&self, error: &str);
}

/// `recoverDeletedChatCanvas(deps, chatId)`: startup roll-forward of a chat delete with the same
/// two canvas passes around `remove`:
/// - Before `remove`: when metadata is still present, prunes `Comments` on its workspace (a
///   failure propagates so the delete stays pending).
/// - Runs `remove`.
/// - After `remove`: prunes `All` on that workspace, or across every canvas returned by
///   `workspace_ids()` when the crash came after `remove` committed (and the chat's workspace
///   metadata is already gone). Post-remove errors are reported to `on_error`.
pub fn recover_deleted_chat_canvas(deps: &dyn DeletedChatCanvasRecovery, chat_id: &str) -> AppResult<()> {
    let meta = deps.get_meta(chat_id)?;
    let workspace_id = meta.as_ref().map(persisted_chat_workspace_id);
    if let Some(ws_id) = workspace_id.as_deref() {
        deps.cleanup().forget_chat(chat_id, ws_id, DesignChatCleanupScope::Comments)?;
    }
    deps.remove(chat_id)?;
    let target_ids = match workspace_id {
        Some(ws_id) => vec![ws_id],
        None => match deps.workspace_ids() {
            Ok(ids) => ids,
            Err(error) => {
                deps.on_error(&error);
                return Ok(());
            }
        },
    };
    for id in target_ids {
        if let Err(error) = deps.cleanup().forget_chat(chat_id, &id, DesignChatCleanupScope::All) {
            deps.on_error(&error);
        }
    }
    Ok(())
}

/// `DesignCanvasCarryOutcome`: whether a No workspace chat's canvas pages came along on attach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignCanvasCarryOutcome {
    /// Pages came over to the target workspace's canvas.
    Carried,
    /// There were no frames to carry.
    Nothing,
    /// Merging exceeded a canvas limit, so nothing came over.
    TooLarge,
}

/// Input to [`DesignCanvasCarry::carry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignCanvasCarryInput<'a> {
    /// The attaching chat.
    pub chat_id: &'a str,
    /// Names the carried pages: `"<label> · <page name>"`.
    pub label: &'a str,
    /// The hidden No workspace id being left behind.
    pub from_workspace_id: &'a str,
    /// The project workspace id receiving the chat.
    pub to_workspace_id: &'a str,
    /// `(from, to)` relative POSIX paths of copied scratch files.
    pub copied: &'a [(String, String)],
}

/// `DesignCanvasCarry`: brings a No workspace chat's private canvas pages into the target project
/// workspace on attach.
pub trait DesignCanvasCarry: Send + Sync {
    /// Merges the private canvas pages into the target workspace's canvas.
    fn carry(&self, input: &DesignCanvasCarryInput<'_>) -> AppResult<DesignCanvasCarryOutcome>;
}

/// `designPagesOnEntry(chat, workspaceRoot)`: runs once design mode turns on to claim the chat's
/// page on the workspace canvas and place earlier HTML pages.
pub trait DesignPagesOnEntry: Send + Sync {
    /// Claims the chat's page and places earlier HTML pages for `workspace_root`.
    fn on_entry(&self, chat: &Object, workspace_root: &str) -> AppResult<()>;
}

/// `setDesignMode`'s options.
#[derive(Clone, Copy, Default)]
pub struct SetDesignModeOptions<'a> {
    /// Fences and feature-ownership refusal.
    pub mutation: ChatMutationOptions<'a>,
    /// Answer only once entry has claimed the chat's page (Aiden's card), logging a failure.
    pub await_entry: bool,
}

/// `Pick<DesignRefusedWorkspaces, "has" | "beginMoveCommit">`: the surface
/// [`super::ChatApplicationService`] needs to refuse workspace moves while refused Design edits
/// exist and to linearize durable workspace commits against concurrent invalid saves.
pub trait DesignRefusedWorkspacesPort: Send + Sync {
    /// Whether any live window currently holds refused Design canvas edits for `workspace_id`.
    fn has(&self, workspace_id: &str) -> bool;
    /// Atomically verifies `workspace_id` has no refused edits and opens a commit barrier until
    /// the returned release callback runs.
    fn begin_move_commit(&self, workspace_id: &str) -> AppResult<Release>;
}

/// Outcome of linearizing an invalid canvas save against a concurrent workspace move commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidSaveSettlement {
    /// The chat stayed in the expected workspace (or vanished); marked refused iff the sender was
    /// still current when the commit barrier cleared.
    Invalid,
    /// The chat moved to `workspace_id` while the save was in flight; any refusal on the old
    /// workspace was cleared and no stale refusal remains.
    Moved {
        /// The chat's authoritative new workspace id.
        workspace_id: String,
    },
}

#[derive(Default)]
struct RefusedState {
    by_sender: HashMap<String, HashSet<String>>,
    sender_epochs: HashMap<String, u64>,
    committing_moves: HashMap<String, usize>,
}

impl RefusedState {
    fn has(&self, workspace_id: &str) -> bool {
        self.by_sender.values().any(|workspaces| workspaces.contains(workspace_id))
    }

    fn clear_for_sender(&mut self, sender: &str, workspace_id: &str) {
        if let Some(workspaces) = self.by_sender.get_mut(sender) {
            workspaces.remove(workspace_id);
            if workspaces.is_empty() {
                self.by_sender.remove(sender);
            }
        }
    }

    fn is_committing(&self, workspace_id: &str) -> bool {
        self.committing_moves.get(workspace_id).copied().unwrap_or(0) > 0
    }
}

#[derive(Default)]
struct RefusedInner {
    state: Mutex<RefusedState>,
    cv: Condvar,
}

struct CommitBarrierToken {
    inner: Arc<RefusedInner>,
    workspace_id: String,
    released: bool,
}

impl CommitBarrierToken {
    fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = state.committing_moves.get_mut(&self.workspace_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.committing_moves.remove(&self.workspace_id);
            }
        }
        self.inner.cv.notify_all();
    }
}

impl Drop for CommitBarrierToken {
    fn drop(&mut self) {
        self.release();
    }
}

/// `createDesignRefusedWorkspaces()`: authoritative cross-window tracker of workspaces whose open
/// or stashed Design canvas in a renderer window currently holds unpersisted refused edits.
///
/// Scoped per sender window so reload/crash/close clears only that window's entries, while
/// cross-window workspace mutations acquire [`Self::begin_move_commit`] to linearize against
/// concurrent invalid saves.
///
/// Sender IDs must be unique per window lifetime and never reused (for example, monotonic
/// `WebContents` IDs). Call [`Self::unregister_sender`] when a window permanently closes so its
/// epoch entry is dropped without letting a late save collide with a future window.
#[derive(Clone, Default)]
pub struct DesignRefusedWorkspaces {
    inner: Arc<RefusedInner>,
}

impl DesignRefusedWorkspaces {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `workspace_id` as holding refused edits for `sender`.
    pub fn mark(&self, sender: &str, workspace_id: &str) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.by_sender.entry(sender.to_owned()).or_default().insert(workspace_id.to_owned());
    }

    /// Clears `sender`'s refusal lock on `workspace_id` (other windows' locks stay intact).
    pub fn clear(&self, sender: &str, workspace_id: &str) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.clear_for_sender(sender, workspace_id);
    }

    /// Clears every refusal lock held by `sender` (e.g. on window reload or close).
    pub fn clear_sender(&self, sender: &str) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.by_sender.remove(sender);
    }

    /// Advances `sender`'s document epoch and clears every refusal lock held by `sender`.
    /// Any in-flight invalid save that captured an earlier epoch will not mark a stale refusal.
    pub fn reset_sender(&self, sender: &str) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let epoch = state.sender_epochs.entry(sender.to_owned()).or_insert(0);
        *epoch = epoch.wrapping_add(1);
        state.by_sender.remove(sender);
    }

    /// Permanently forgets a closed or destroyed `sender`, dropping both its refusal locks and its
    /// epoch entry so long-lived processes do not retain per-window entries after windows close.
    ///
    /// Callers must pass unique, non-reusable sender IDs and call this only once the sender is
    /// permanently destroyed (`sender_is_destroyed() == true`), so a late save from the old window
    /// cannot match a new window's initial epoch.
    pub fn unregister_sender(&self, sender: &str) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.by_sender.remove(sender);
        state.sender_epochs.remove(sender);
    }

    /// Current document epoch for `sender`, captured before an async save starts.
    pub fn sender_epoch(&self, sender: &str) -> u64 {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.sender_epochs.get(sender).copied().unwrap_or(0)
    }

    /// Clears every window's refusal lock on `workspace_id`.
    pub fn clear_workspace(&self, workspace_id: &str) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.by_sender.retain(|_, workspaces| {
            workspaces.remove(workspace_id);
            !workspaces.is_empty()
        });
    }

    /// Whether any live window currently holds refused edits for `workspace_id`.
    pub fn has(&self, workspace_id: &str) -> bool {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.has(workspace_id)
    }

    /// Asserts `workspace_id` has no refused edits and opens a commit barrier until the returned
    /// release callback runs (or is dropped).
    pub fn begin_move_commit(&self, workspace_id: &str) -> AppResult<Release> {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.has(workspace_id) {
            return Err(REFUSED_DESIGN_MOVE_ERROR.to_owned());
        }
        *state.committing_moves.entry(workspace_id.to_owned()).or_insert(0) += 1;
        let mut token = CommitBarrierToken {
            inner: Arc::clone(&self.inner),
            workspace_id: workspace_id.to_owned(),
            released: false,
        };
        Ok(Box::new(move || token.release()))
    }

    /// Whether any workspace move is currently holding a commit barrier on `workspace_id`.
    pub fn is_move_committing(&self, workspace_id: &str) -> bool {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.is_committing(workspace_id)
    }

    /// Blocks until every active move-commit barrier on `workspace_id` has released.
    pub fn wait_for_move_commit(&self, workspace_id: &str) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.is_committing(workspace_id) {
            state = self.inner.cv.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Linearizes an invalid canvas save targeting `workspace_id` against any concurrent chat move
    /// committing out of `workspace_id`: waits for active commit barriers, re-reads the chat's
    /// authoritative workspace via `current_workspace_id`, returns [`InvalidSaveSettlement::Moved`]
    /// if the chat moved, and otherwise atomically marks `workspace_id` iff no new commit barrier
    /// opened and the sender is neither destroyed nor reset since `captured_epoch`.
    pub fn settle_invalid_save(
        &self,
        sender: &str,
        workspace_id: &str,
        captured_epoch: u64,
        sender_is_destroyed: impl Fn() -> bool,
        mut current_workspace_id: impl FnMut() -> AppResult<Option<String>>,
    ) -> AppResult<InvalidSaveSettlement> {
        loop {
            self.wait_for_move_commit(workspace_id);
            let Some(live_workspace_id) = current_workspace_id()? else {
                return Ok(InvalidSaveSettlement::Invalid);
            };
            if live_workspace_id != workspace_id {
                self.clear(sender, workspace_id);
                return Ok(InvalidSaveSettlement::Moved { workspace_id: live_workspace_id });
            }
            // Invoke `sender_is_destroyed` outside the mutex so a callback touching this tracker
            // cannot deadlock.
            if sender_is_destroyed() {
                return Ok(InvalidSaveSettlement::Invalid);
            }
            let marked = {
                let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.is_committing(workspace_id) {
                    continue;
                }
                let epoch_matches = state.sender_epochs.get(sender).copied().unwrap_or(0) == captured_epoch;
                if epoch_matches {
                    state.by_sender.entry(sender.to_owned()).or_default().insert(workspace_id.to_owned());
                }
                epoch_matches
            };
            // Re-check outside the lock in case the sender was destroyed and unregistered between
            // the pre-lock check and acquiring the mutex.
            if marked && sender_is_destroyed() {
                self.clear(sender, workspace_id);
            }
            return Ok(InvalidSaveSettlement::Invalid);
        }
    }
}

impl DesignRefusedWorkspacesPort for DesignRefusedWorkspaces {
    fn has(&self, workspace_id: &str) -> bool {
        DesignRefusedWorkspaces::has(self, workspace_id)
    }

    fn begin_move_commit(&self, workspace_id: &str) -> AppResult<Release> {
        DesignRefusedWorkspaces::begin_move_commit(self, workspace_id)
    }
}

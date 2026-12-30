//! Rollback of a turn from the chat (`rollbackChatTurnCheckpoint`, `git:rollbackTurn`), and the two
//! things that change no file: what the turn changed, and the patch that takes it back.
//!
//! A rollback overwrites files, so every check of `checkpoint_restore_safety` runs twice: first in
//! main's order, then again under the lock that every change Aiden makes to the repository takes,
//! right before the write. Nothing here runs without the person's second press.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;

use aiden_chats::ChatStore;
use aiden_chats::application::chat_workspace_gate::ChatWorkspaceMutationGate;
use aiden_chats::checkpoint_restore_safety::{RollbackRefusal, RollbackSafetySource, check_turn_rollback_safety};
use aiden_chats::deletion::ChatDeletionGate;
use aiden_config::PortableConfigStores;
use aiden_core::Clock;
use aiden_feature_transcript::turn_checkpoint::RollbackStep;
use aiden_git::{CancelToken, GitService, RestoreTurnCheckpoint, TurnDiff, TurnDiffInput};
use aiden_json::{Object, Value};
use aiden_shared::turn_checkpoints::{MAX_TURN_DIFF_BYTES, RecordedTurnCheckpoint, recorded_checkpoint};
use rune::Tx;

use crate::app::App;
use crate::environment_ui::branches::usable_folder;
use crate::environment_ui::operations::WorkspaceOperations;
use crate::subagents_core::DesktopSubagentCore;
use crate::turns::goal_engine::GoalLinks;

const NO_CHECKPOINT: &str = "No Git checkpoint was recorded for this turn.";
const NOT_IN_WORKSPACE: &str = "This chat does not belong to the selected workspace.";
const FAILED: &str = "Aiden could not roll back this turn.";
/// The window starts no reply in a chat whose files are being put back.
pub(crate) const ROLLING_BACK: &str = "Aiden is restoring files for this chat. Try again in a moment.";
const NOT_SAVED: &str = "The files are back as they were before this turn, but Aiden could not save that in this chat.";

/// How a rollback ended without an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RollbackEnd {
    RolledBack,
    Blocked(RollbackRefusal),
}

/// What a rollback works with, away from the window.
#[derive(Clone)]
pub(crate) struct Rollback {
    chats: Arc<ChatStore>,
    stores: Arc<PortableConfigStores>,
    git: Arc<GitService>,
    links: Arc<GoalLinks>,
    deleting: Arc<ChatDeletionGate>,
    moves: ChatWorkspaceMutationGate,
    helpers: Arc<DesktopSubagentCore>,
    workspaces: WorkspaceOperations,
    clock: Arc<dyn Clock>,
}

impl RollbackSafetySource for Rollback {
    fn is_chat_busy(&self, chat_id: &str) -> bool {
        self.links.is_chat_busy(chat_id) || self.deleting.is_deleting(chat_id)
    }
    fn workspaces(&self) -> Result<Vec<Object>, String> {
        let workspaces = self.stores.list_workspaces().map_err(|error| error.to_string())?;
        Ok(workspaces.into_iter().filter_map(|workspace| workspace.as_object().cloned()).collect())
    }
    fn chats(&self) -> Result<Vec<Object>, String> {
        self.chats.list(None).map_err(|error| error.to_string())
    }
    fn chat(&self, chat_id: &str) -> Result<Option<Object>, String> {
        self.chats.get(chat_id).map_err(|error| error.to_string())
    }
    fn running_helper_workspaces(&self) -> Result<Vec<String>, String> {
        self.helpers.running_helper_workspaces()
    }
}

/// A turn of a chat in the workspace the person looks at.
struct Asked {
    workspace: Object,
    folder: PathBuf,
}

impl Rollback {
    pub(crate) fn of(app: &App) -> Self {
        Self {
            chats: Arc::clone(&app.services.chats),
            stores: Arc::clone(&app.services.stores),
            git: Arc::clone(&app.services.git),
            links: Arc::clone(&app.goals.engine.links),
            deleting: Arc::clone(&app.services.deleting_chats),
            moves: app.workspace_changes.chat_moves.clone(),
            helpers: Arc::clone(&app.services.subagents_core),
            workspaces: WorkspaceOperations::of(app),
            clock: Arc::clone(&app.env.clock),
        }
    }

    /// Runs `work` as an operation of the workspace: a change of its access or its removal stops
    /// the work first and waits for it.
    fn in_workspace<T>(
        &self,
        workspace_id: &str,
        work: impl FnOnce(&Asked, &CancelToken) -> Result<T, String>,
    ) -> Result<T, String> {
        let (asked, admission) = self.workspaces.admit(workspace_id, || {
            let folder = usable_folder(&self.stores, workspace_id)?;
            let workspace = self.stores.get_workspace(workspace_id).map_err(|error| error.to_string())?;
            let workspace = workspace.as_ref().and_then(Value::as_object).cloned();
            Ok(Asked { workspace: workspace.ok_or("This workspace no longer exists.")?, folder })
        })?;
        let cancel = CancelToken::new();
        let stopped = cancel.clone();
        admission.on_abort(move || stopped.cancel());
        if admission.aborted() {
            cancel.cancel();
        }
        work(&asked, &cancel)
    }

    /// `rollbackChatTurnCheckpoint`.
    pub(crate) fn run(&self, workspace_id: &str, chat_id: &str, turn_id: &str) -> Result<RollbackEnd, String> {
        self.in_workspace(workspace_id, |asked, cancel| {
            // The chat starts no reply through this gate and stays in its workspace until the end.
            let Some(_held) = self.moves.try_begin(chat_id, false) else {
                return Err("This chat is changing workspaces. Try again in a moment.".to_owned());
            };
            let safe = || check_turn_rollback_safety(self, chat_id, &asked.workspace);
            if let Err(refusal) = safe() {
                return Ok(RollbackEnd::Blocked(refusal));
            }
            let Some(chat) = self.chat(chat_id)? else { return Err(NO_CHECKPOINT.to_owned()) };
            if chat.get("workspaceId").and_then(Value::as_str) != Some(workspace_id) {
                return Ok(RollbackEnd::Blocked(RollbackRefusal::ChatMoved));
            }
            let Some(checkpoint) = recorded_checkpoint(&chat, turn_id) else { return Err(NO_CHECKPOINT.to_owned()) };
            if self.is_chat_busy(chat_id) {
                return Ok(RollbackEnd::Blocked(RollbackRefusal::ActiveGeneration));
            }
            let refused = Cell::new(None);
            let may_write = || {
                refused.set(safe().err());
                refused.get().is_none()
            };
            let restored = self
                .git
                .restore_turn_checkpoint(
                    &asked.folder,
                    &checkpoint.pre_ref,
                    Some(&checkpoint.post_ref),
                    checkpoint.post_head.as_deref(),
                    &may_write,
                    Some(cancel),
                )
                .map_err(|error| error.message)?;
            match restored {
                RestoreTurnCheckpoint::Restored { .. } => {}
                RestoreTurnCheckpoint::Diverged => return Ok(RollbackEnd::Blocked(RollbackRefusal::WorktreeDiverged)),
                RestoreTurnCheckpoint::Refused => {
                    let refusal = refused.get().unwrap_or(RollbackRefusal::UnverifiableUsers);
                    return Ok(RollbackEnd::Blocked(refusal));
                }
            }
            match self.chats.mark_turn_checkpoint_rolled_back(chat_id, turn_id, self.clock.now_ms()) {
                Ok(true) => Ok(RollbackEnd::RolledBack),
                Ok(false) | Err(_) => Err(NOT_SAVED.to_owned()),
            }
        })
    }

    /// `queryTurnCheckpointDiff`.
    fn diff(&self, workspace_id: &str, chat_id: &str, turn_id: &str, reverse: bool) -> Result<TurnDiff, String> {
        self.in_workspace(workspace_id, |asked, cancel| {
            let chat = self.chat(chat_id)?.ok_or(NO_CHECKPOINT)?;
            if chat.get("workspaceId").and_then(Value::as_str) != Some(workspace_id) {
                return Err(NOT_IN_WORKSPACE.to_owned());
            }
            let RecordedTurnCheckpoint { pre_ref, post_ref, pre_head, post_head, .. } =
                recorded_checkpoint(&chat, turn_id).ok_or(NO_CHECKPOINT)?;
            let input = TurnDiffInput { pre_ref, post_ref, pre_head, post_head, reverse, ..TurnDiffInput::default() };
            self.git.diff_turn_checkpoints(&asked.folder, &input, Some(cancel)).map_err(|error| error.message)
        })
    }
}

/// The patch to copy, or why there is none: a part of one would apply and leave a mix of files.
fn whole_patch(diff: TurnDiff) -> Result<String, String> {
    if diff.truncated {
        let limit = MAX_TURN_DIFF_BYTES / 1024;
        return Err(format!(
            "The reverse patch for this turn is over {limit} KB, so a copy would be incomplete. View the turn diff \
             instead."
        ));
    }
    if diff.patch.contains(char::REPLACEMENT_CHARACTER) {
        return Err("This turn changed text that is not UTF-8, so a copy of its reverse patch would not apply. View \
                    the turn diff instead."
            .to_owned());
    }
    if diff.patch.is_empty() {
        return Err("There is nothing to take back in a patch for this turn.".to_owned());
    }
    Ok(diff.patch)
}

impl App {
    /// The open chat and its workspace, for work on one of its turns.
    fn turn_owner(&self) -> Option<(String, String)> {
        let chat_id = self.open_chat_id()?.to_owned();
        let meta = self.services.chats.get_meta(&chat_id).ok().flatten()?;
        Some((meta.get("workspaceId")?.as_str()?.to_owned(), chat_id))
    }

    /// Says `message` under the turn, or as a toast once another chat is open.
    fn note_turn_checkpoint(&mut self, chat_id: &str, turn_id: &str, message: String) {
        if self.open_chat_id() == Some(chat_id) {
            self.transcript_ui.set_turn_checkpoint_note(turn_id, Some(message));
        } else {
            self.toast_error_now(&message, None);
        }
        self.sync();
    }

    /// Whether files of `chat_id` are being put back now.
    pub(crate) fn is_rolling_back(&self, chat_id: &str) -> bool {
        self.turns.rolling_back.contains(chat_id)
    }

    /// Puts the files of `turn_id` back; the person confirmed it.
    pub(crate) fn rollback_turn_of_open_chat(&mut self, turn_id: &str) {
        let Some((workspace_id, chat_id)) = self.turn_owner() else { return };
        if !self.turns.rolling_back.insert(chat_id.clone()) {
            return;
        }
        let (rollback, turn_id) = (Rollback::of(self), turn_id.to_owned());
        self.transcript_ui.set_rollback_step(&turn_id, RollbackStep::RollingBack);
        let started = {
            let (workspace_id, chat_id, turn_id) = (workspace_id.clone(), chat_id.clone(), turn_id.clone());
            let work = {
                let (workspace_id, chat_id, turn_id) = (workspace_id.clone(), chat_id.clone(), turn_id.clone());
                move || rollback.run(&workspace_id, &chat_id, &turn_id)
            };
            self.run_apart(work, move |s, end| s.rollback_ended(&workspace_id, &chat_id, &turn_id, end))
        };
        if let Err(error) = started {
            self.rollback_ended(&workspace_id, &chat_id, &turn_id, Err(error));
        }
        self.sync();
    }

    fn rollback_ended(&mut self, workspace_id: &str, chat_id: &str, turn_id: &str, end: Result<RollbackEnd, String>) {
        self.turns.rolling_back.remove(chat_id);
        let step = match end {
            Ok(RollbackEnd::RolledBack) => RollbackStep::Done,
            Ok(RollbackEnd::Blocked(refusal)) => RollbackStep::Blocked(refusal.message().to_owned()),
            Err(error) if error.is_empty() => RollbackStep::Failed(FAILED.to_owned()),
            Err(error) => RollbackStep::Failed(error),
        };
        // Also after a failure: some of the files may be back.
        if !matches!(step, RollbackStep::Blocked(_)) {
            self.workspace_files_touched(workspace_id);
            self.git_changed(workspace_id);
        }
        if self.open_chat_id() == Some(chat_id) {
            self.transcript_ui.set_rollback_step(turn_id, step);
            self.reload_transcript();
        } else if let RollbackStep::Blocked(message) | RollbackStep::Failed(message) = step {
            self.toast_error_now(&message, None);
        }
        self.reload_chats();
        self.sync();
    }

    /// Shows what `turn_id` changed: Review with the files of the turn marked.
    pub(crate) fn open_turn_diff_of_open_chat(&mut self, turn_id: &str) {
        self.read_turn_diff(turn_id, false, |s, _, _, diff| {
            let paths: Vec<String> = diff?.files.into_iter().map(|file| file.path).collect();
            s.after_window_task(move |s, tx| s.git_review_focus(paths.first().map(String::as_str), &paths, tx));
            Ok(())
        });
    }

    /// Copies the patch that takes `turn_id` back, whole or not at all.
    pub(crate) fn copy_reverse_patch_of_open_chat(&mut self, turn_id: &str) {
        self.read_turn_diff(turn_id, true, |s, chat_id, turn_id, diff| {
            let patch = whole_patch(diff?)?;
            s.after_window_task(move |_, tx: &mut Tx| tx.copy(patch));
            if s.open_chat_id() == Some(chat_id) {
                let now = s.now() as f64;
                s.transcript_ui.reverse_patch_copied(turn_id, now);
            }
            Ok(())
        });
    }

    fn read_turn_diff(
        &mut self,
        turn_id: &str,
        reverse: bool,
        done: impl FnOnce(&mut Self, &str, &str, Result<TurnDiff, String>) -> Result<(), String> + Send + 'static,
    ) {
        let Some((workspace_id, chat_id)) = self.turn_owner() else { return };
        self.transcript_ui.set_turn_checkpoint_note(turn_id, None);
        let (reader, turn) = (Rollback::of(self), turn_id.to_owned());
        let work = {
            let (chat_id, turn) = (chat_id.clone(), turn.clone());
            move || reader.diff(&workspace_id, &chat_id, &turn, reverse)
        };
        let asked = chat_id.clone();
        let started = self.run_apart(work, move |s, diff| {
            if let Err(message) = done(s, &asked, &turn, diff) {
                s.note_turn_checkpoint(&asked, &turn, message);
            }
            s.sync();
        });
        if let Err(message) = started {
            self.note_turn_checkpoint(&chat_id, turn_id, message);
        }
    }
}

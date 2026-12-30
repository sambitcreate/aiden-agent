//! Which groups of ended helpers still have to be told to their chat, and who waits for that.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, MutexGuard, PoisonError};

use super::{BackgroundSubagentNotices, proof_for};
use crate::control_v2::SubagentControlChatScope;

/// `MAX_SUPPRESSED_RUN_IDS`.
const MAX_TOLD_RUNS: usize = 1_024;

pub(super) type NoticeListener = Arc<dyn Fn(&str) + Send + Sync>;
/// `(chatId, groupId)`.
type GroupKey = (String, String);

#[derive(Default)]
pub(super) struct NoticeGroups {
    /// Groups whose notice waits for its timer, and the runs it is about.
    pending: HashMap<GroupKey, HashSet<String>>,
    flushing: HashSet<GroupKey>,
    /// Groups whose timer fired during their flush.
    flush_again: HashSet<GroupKey>,
    deleted_chats: HashSet<String>,
    /// `(chatId, runId)` of runs whose end the caller knows of, the oldest first.
    told: VecDeque<(String, String)>,
}

impl NoticeGroups {
    /// False when the group waited already, or the run's end is no news.
    pub(super) fn owe(&mut self, chat_id: &str, group_id: &str, run_id: &str) -> bool {
        if self.is_deleted(chat_id) || self.is_told_by_caller(chat_id, run_id) {
            return false;
        }
        let runs = self.pending.entry((chat_id.to_owned(), group_id.to_owned())).or_default();
        let first = runs.is_empty();
        runs.insert(run_id.to_owned());
        first
    }

    pub(super) fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub(super) fn is_deleted(&self, chat_id: &str) -> bool {
        self.deleted_chats.contains(chat_id)
    }

    pub(super) fn chat_deleted(&mut self, chat_id: &str) {
        self.deleted_chats.insert(chat_id.to_owned());
        self.pending.retain(|(chat, _), _| chat != chat_id);
        self.flush_again.retain(|(chat, _)| chat != chat_id);
    }

    pub(super) fn is_told_by_caller(&self, chat_id: &str, run_id: &str) -> bool {
        self.told.iter().any(|(chat, run)| chat == chat_id && run == run_id)
    }

    fn told_by_caller(&mut self, chat_id: &str, run_id: &str) {
        if !self.is_told_by_caller(chat_id, run_id) {
            self.told.push_back((chat_id.to_owned(), run_id.to_owned()));
            if self.told.len() > MAX_TOLD_RUNS {
                self.told.pop_front();
            }
        }
        self.pending.retain(|(chat, _), runs| chat != chat_id || !runs.remove(run_id) || !runs.is_empty());
    }

    fn has_pending(&self, chat_id: &str) -> bool {
        self.pending.keys().chain(&self.flushing).any(|(chat, _)| chat == chat_id)
    }
}

/// A group whose notice is being posted, until dropped.
pub(super) struct GroupFlush<'a> {
    notices: &'a BackgroundSubagentNotices,
    key: GroupKey,
    over: bool,
}

impl GroupFlush<'_> {
    /// Whether more helpers of the group ended meanwhile, so it has to be told once more. The flush
    /// is over when not.
    pub(super) fn again(&mut self) -> bool {
        let mut groups = self.notices.groups();
        let again = groups.flush_again.remove(&self.key);
        if again {
            groups.pending.remove(&self.key);
        } else {
            groups.flushing.remove(&self.key);
        }
        self.over = !again;
        again
    }
}

impl Drop for GroupFlush<'_> {
    fn drop(&mut self) {
        if !self.over {
            let mut groups = self.notices.groups();
            groups.flushing.remove(&self.key);
            groups.flush_again.remove(&self.key);
        }
        self.notices.changed(&self.key.0);
    }
}

impl BackgroundSubagentNotices {
    pub(super) fn groups(&self) -> MutexGuard<'_, NoticeGroups> {
        self.groups.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn changed(&self, chat_id: &str) {
        let listeners = self.listeners.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for listener in listeners {
            listener(chat_id);
        }
    }

    /// TS `onChange`: `listener` hears a chat's id when a notice for it is over or not owed any more.
    pub fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }

    /// TS `hasPending`: a helper's end waits to be told to this chat, or is being told.
    pub fn has_pending(&self, chat_id: &str) -> bool {
        self.groups().has_pending(chat_id)
    }

    /// `None` when the chat is gone, or while another flush of the group runs, which then takes
    /// this one along.
    pub(super) fn begin_flush(&self, chat_id: &str, group_id: &str) -> Option<GroupFlush<'_>> {
        let key = (chat_id.to_owned(), group_id.to_owned());
        let mut groups = self.groups();
        if groups.is_deleted(chat_id) {
            groups.pending.remove(&key);
            return None;
        }
        if !groups.flushing.insert(key.clone()) {
            groups.flush_again.insert(key);
            return None;
        }
        groups.pending.remove(&key);
        drop(groups);
        Some(GroupFlush { notices: self, key, over: false })
    }

    /// TS `markConsumedByWait`: the chat read the helper's end itself, so no notice repeats it.
    /// Whether the notice was still owed.
    pub async fn mark_consumed_by_wait(&self, scope: &SubagentControlChatScope, run_id: &str) -> Result<bool, String> {
        self.told_by_caller(scope, run_id).await
    }

    /// TS `markStoppedByCaller`: whoever stops the helper knows of its end, so its chat is not told.
    pub async fn mark_stopped_by_caller(&self, scope: &SubagentControlChatScope, run_id: &str) -> Result<bool, String> {
        self.told_by_caller(scope, run_id).await
    }

    async fn told_by_caller(&self, scope: &SubagentControlChatScope, run_id: &str) -> Result<bool, String> {
        self.groups().told_by_caller(&scope.chat_id, run_id);
        self.changed(&scope.chat_id);
        let Some(run) = self.lifecycle.get(run_id).await? else {
            return Ok(false);
        };
        if run.snapshot.chat_id != scope.chat_id
            || run.snapshot.workspace_id != scope.workspace_id
            || !run.snapshot.state.is_terminal()
        {
            return Ok(false);
        }
        let proof = proof_for(&run, super::BackgroundManagementAction::Status);
        Ok(self.lifecycle.mark_notice_delivered(&proof).await?.0)
    }
}

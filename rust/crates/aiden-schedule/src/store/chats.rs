//! Tasks letting go of chats that were deleted or moved.

use super::{Mutation, ScheduleStore, always_current, next_task_revision};
use crate::types::ScheduledTask;

impl ScheduleStore {
    /// Clear a missing dedicated `chat_id` so the next run can recreate it.
    pub async fn clear_chat_id(&self, id: &str) -> Result<Option<ScheduledTask>, String> {
        self.update_tasks(
            |draft, now_ms| {
                let Some(task) = draft.iter_mut().find(|t| t.id == id) else {
                    return Ok(Mutation::Skip(None));
                };
                task.chat_id = None;
                task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                Ok(Mutation::Commit(Some(task.clone())))
            },
            &always_current,
        )
        .await
    }

    /// `releaseOriginChat(chatId)`: a deleted chat's tasks go back to their own chats. Returns their ids.
    pub async fn release_origin_chat(&self, chat_id: &str) -> Result<Vec<String>, String> {
        self.release_chat(chat_id, false).await
    }

    /// `releaseMovedChat(chatId)`: a chat moved to another workspace, so every task that posted into
    /// it, or whose own chat it was, lets go of it. Returns their ids.
    pub async fn release_moved_chat(&self, chat_id: &str) -> Result<Vec<String>, String> {
        self.release_chat(chat_id, true).await
    }

    async fn release_chat(&self, chat_id: &str, own_chat: bool) -> Result<Vec<String>, String> {
        self.update_tasks(
            |draft, now_ms| {
                let mut released = Vec::new();
                for task in draft.iter_mut() {
                    let posts = task.origin_chat_id.as_deref() == Some(chat_id);
                    let owns = own_chat && task.chat_id.as_deref() == Some(chat_id);
                    if !posts && !owns {
                        continue;
                    }
                    if posts {
                        task.origin_chat_id = None;
                    }
                    if owns {
                        task.chat_id = None;
                    }
                    task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                    released.push(task.id.clone());
                }
                Ok(if released.is_empty() { Mutation::Skip(released) } else { Mutation::Commit(released) })
            },
            &always_current,
        )
        .await
    }

    /// Detach a chat that moved to a different workspace from any task posting into it or owning it.
    pub async fn detach_moved_chat(&self, chat_id: &str, new_workspace_id: Option<&str>) -> Result<usize, String> {
        self.update_tasks(
            |draft, now_ms| {
                let mut touched = 0usize;
                for task in draft.iter_mut() {
                    if task.workspace_id.as_deref() == new_workspace_id {
                        continue;
                    }
                    let mut changed = false;
                    if task.origin_chat_id.as_deref() == Some(chat_id) {
                        task.origin_chat_id = None;
                        changed = true;
                    }
                    if task.chat_id.as_deref() == Some(chat_id) {
                        task.chat_id = None;
                        changed = true;
                    }
                    if changed {
                        task.updated_at = next_task_revision(now_ms, Some(task.updated_at));
                        touched += 1;
                    }
                }
                Ok(if touched > 0 { Mutation::Commit(touched) } else { Mutation::Skip(0) })
            },
            &always_current,
        )
        .await
    }
}

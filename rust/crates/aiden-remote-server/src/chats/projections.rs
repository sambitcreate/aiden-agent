//! The projections of the chats phones keep polling (`cachedProjection`, `chatCacheKey`), so an
//! unchanged chat is neither hashed nor projected again.
//!
//! A chat is recognized by its `summaryRevision`, which the store renews on every write; a chat
//! without one is never kept.

use std::sync::{Mutex, PoisonError};

use aiden_chats::is_chat_summary_revision;
use aiden_json::{Object, Value};
use aiden_remote_host::HostResult;
use aiden_remote_host::chats::{chat_revision, project_chat_at};

/// `MAX_CACHED_CHAT_PROJECTIONS`.
const MAX_CHATS: usize = 64;
/// The projections kept, together: larger chats are projected on each read.
const MAX_BYTES: usize = 8 * 1024 * 1024;

struct Projection {
    title_pending: bool,
    value: Value,
    bytes: usize,
}

struct Kept {
    id: String,
    key: String,
    revision: String,
    projection: Option<Projection>,
}

/// The chats read most recently, newest last.
#[derive(Default)]
pub(super) struct Projections(Mutex<Vec<Kept>>);

/// `chatCacheKey(chat)`; `None` for a chat without a revision of its own.
fn chat_key(chat: &Object) -> Option<String> {
    let revision = chat.get("summaryRevision")?.as_str().filter(|value| is_chat_summary_revision(value))?;
    let messages = chat.get("messages").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let last = messages.last().and_then(Value::as_object);
    let of_chat = ["workspaceId", "botId", "title", "providerId", "model", "thinkingLevel", "createdAt", "updatedAt"]
        .into_iter()
        .chain(["forkedFrom"])
        .map(|field| chat.get(field));
    let of_last = ["id", "createdAt"].into_iter().map(|field| last.and_then(|message| message.get(field)));
    let fields = of_chat.chain(of_last).map(|value| value.cloned().unwrap_or(Value::Null)).collect();
    Some(format!("{revision} {} {}", messages.len(), aiden_json::to_string(&Value::Array(fields))))
}

impl Projections {
    /// Runs `with` on what is kept for `chat`, making it the newest; `None` when it changed.
    fn kept<T>(&self, id: &str, key: &str, with: impl FnOnce(&Kept) -> Option<T>) -> Option<T> {
        let mut chats = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let index = chats.iter().position(|kept| kept.id == id && kept.key == key)?;
        let kept = chats.remove(index);
        let found = with(&kept);
        chats.push(kept);
        found
    }

    fn keep(&self, new: Kept) {
        let mut chats = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        chats.retain(|kept| kept.id != new.id);
        chats.push(new);
        let bytes =
            |chats: &[Kept]| -> usize { chats.iter().filter_map(|k| k.projection.as_ref()).map(|p| p.bytes).sum() };
        while chats.len() > MAX_CHATS || bytes(&chats) > MAX_BYTES {
            chats.remove(0);
        }
    }

    /// [`chat_revision`] of `chat`.
    pub(super) fn revision(&self, chat: &Object) -> String {
        let (Some(id), Some(key)) = (chat.get("id").and_then(Value::as_str), chat_key(chat)) else {
            return chat_revision(chat);
        };
        if let Some(revision) = self.kept(id, &key, |kept| Some(kept.revision.clone())) {
            return revision;
        }
        let revision = chat_revision(chat);
        self.keep(Kept { id: id.to_owned(), key, revision: revision.clone(), projection: None });
        revision
    }

    /// `projectAidenRemoteChat(chat, { titlePending })`.
    pub(super) fn project(&self, chat: &Object, title_pending: bool) -> HostResult<Value> {
        let revision = self.revision(chat);
        let (Some(id), Some(key)) = (chat.get("id").and_then(Value::as_str), chat_key(chat)) else {
            return project_chat_at(chat, title_pending, &revision);
        };
        let kept = self.kept(id, &key, |kept| {
            kept.projection.as_ref().filter(|p| p.title_pending == title_pending).map(|p| p.value.clone())
        });
        if let Some(value) = kept {
            return Ok(value);
        }
        let value = project_chat_at(chat, title_pending, &revision)?;
        let bytes = aiden_json::to_string(&value).len();
        if bytes <= MAX_BYTES {
            let projection = Some(Projection { title_pending, value: value.clone(), bytes });
            self.keep(Kept { id: id.to_owned(), key, revision, projection });
        }
        Ok(value)
    }

    /// The chat is gone.
    pub(super) fn forget(&self, chat_id: &str) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).retain(|kept| kept.id != chat_id);
    }
}

impl super::ChatService {
    /// `project(chat)`.
    pub(super) fn project(&self, chat: &Object, chat_id: &str) -> HostResult<Value> {
        self.projections.project(chat, self.title_pending(chat_id))
    }

    /// `requireChatRevision(expected, chat)`, as a yes or no.
    pub(super) fn revision_matches(&self, expected: &str, chat: &Object) -> bool {
        expected == aiden_chats::chat_summary_revision(chat) || expected == self.projections.revision(chat)
    }

    /// `{ chat, branch }`: the chat, now in the worktree's workspace, and that worktree's branch.
    pub(super) fn new_worktree_result(&self, chat: &Object, branch: &str) -> HostResult<Value> {
        let id = chat.get("id").and_then(Value::as_str).unwrap_or_default();
        let mut out = Object::new();
        out.insert("chat", self.project(chat, id)?);
        out.insert("branch", branch.into());
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: usize, revision: char, text: &str) -> Object {
        let chat = aiden_json::json!({
            "id": format!("chat-{id}"),
            "workspaceId": "w",
            "title": "T",
            "createdAt": 1,
            "updatedAt": 2,
            "summaryRevision": format!("rev_{}", revision.to_string().repeat(43)),
            "messages": [{ "id": "m", "role": "user", "content": text, "createdAt": 1 }],
        });
        chat.as_object().unwrap().clone()
    }

    fn text(value: &Value) -> String {
        aiden_json::to_string(value.get("messages").unwrap())
    }

    /// rust-only: an unchanged chat's projection is reused, a write renews it, and one flag never answers for another
    #[test]
    fn a_chat_is_projected_again_only_after_a_write() {
        let kept = Projections::default();
        let first = kept.project(&chat(1, 'a', "one"), false).unwrap();
        // The same stored revision: what the file says is not even looked at.
        assert_eq!(kept.project(&chat(1, 'a', "unseen"), false).unwrap(), first);
        assert_eq!(kept.revision(&chat(1, 'a', "unseen")), chat_revision(&chat(1, 'a', "one")));
        let written = kept.project(&chat(1, 'b', "two"), false).unwrap();
        assert!(text(&written).contains("two"));
        assert_ne!(written.get("revision"), first.get("revision"));
        let pending = kept.project(&chat(1, 'b', "two"), true).unwrap();
        assert_eq!(pending, project_chat_at(&chat(1, 'b', "two"), true, &chat_revision(&chat(1, 'b', "two"))).unwrap());
        kept.forget("chat-1");
        assert!(kept.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_chat_without_a_revision_of_its_own_is_never_kept() {
        let kept = Projections::default();
        let mut legacy = chat(1, 'a', "one");
        legacy.remove("summaryRevision");
        kept.project(&legacy, false).unwrap();
        assert!(kept.0.lock().unwrap().is_empty());
    }

    #[test]
    fn the_oldest_chats_make_room() {
        let kept = Projections::default();
        for id in 0..MAX_CHATS + 1 {
            kept.project(&chat(id, 'a', "x"), false).unwrap();
        }
        assert_eq!(kept.0.lock().unwrap().len(), MAX_CHATS);
        assert!(kept.0.lock().unwrap().iter().all(|chat| chat.id != "chat-0"));
        let large = "x".repeat(150_000);
        for id in 0..MAX_CHATS {
            kept.project(&chat(id, 'b', &large), false).unwrap();
        }
        let chats = kept.0.lock().unwrap();
        assert!(chats.iter().filter_map(|c| c.projection.as_ref()).map(|p| p.bytes).sum::<usize>() <= MAX_BYTES);
        assert!(chats.len() < MAX_CHATS);
    }
}

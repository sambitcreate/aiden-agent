//! Reads that share one parsed copy of a saved chat.
//!
//! Opening a chat reads it for the transcript, its read marker, its model and Aiden Live, and
//! going back to it reads it all again. A parsed chat is kept beside the stamp of the file it came
//! from, so a read of an unchanged file costs one `stat`, and a change by anyone (this store, the
//! Electron app on the same profile, a hand edit) is read again.

use std::sync::Arc;

use aiden_json::Object;

use super::{ChatStore, FileStamp, Policy, Result, as_str};

/// Chats kept.
const KEPT_CHATS: usize = 4;
/// Bytes of chat files kept, together. A larger chat is read each time.
const KEPT_BYTES: u64 = 4 * 1024 * 1024;

struct Kept {
    id: String,
    stamp: FileStamp,
    chat: Arc<Object>,
}

/// The kept chats, the one asked for last at the end.
#[derive(Default)]
pub(super) struct KeptChats(Vec<Kept>);

impl KeptChats {
    fn take(&mut self, id: &str) -> Option<Kept> {
        self.0.iter().position(|kept| kept.id == id).map(|at| self.0.remove(at))
    }

    fn keep(&mut self, kept: Kept) {
        if kept.stamp.size() > KEPT_BYTES {
            return;
        }
        self.0.push(kept);
        while self.0.len() > KEPT_CHATS || self.0.iter().map(|kept| kept.stamp.size()).sum::<u64>() > KEPT_BYTES {
            self.0.remove(0);
        }
    }

    /// A deleted chat's text doesn't stay in memory.
    pub(super) fn forget(&mut self, id: &str) {
        self.take(id);
    }
}

impl ChatStore {
    /// `getWithImageReferences(id)`: the chat as stored.
    pub fn get_with_image_references(&self, id: &str) -> Result<Option<Object>> {
        self.shared(&[id], false, |inner| self.read_chat(inner, id, Policy::Owner))
    }

    /// [`Self::get_with_image_references`] for a caller that only looks: the same parsed chat for
    /// as long as its file stays the same, so [`Arc::ptr_eq`] says nothing was saved in between.
    pub fn get_shared(&self, id: &str) -> Result<Option<Arc<Object>>> {
        self.shared(&[id], false, |inner| {
            // Taken before the read: a write landing in between leaves an older stamp beside the
            // newer chat, which the next call reads again.
            let stamp = FileStamp::of(&self.chat_path(id)?).ok().flatten();
            if let Some(kept) = inner.kept.take(id)
                && Some(kept.stamp) == stamp
                // A provider renamed since is migrated by reading the chat again.
                && self.resolve(as_str(&kept.chat, "providerId")).as_deref() == as_str(&kept.chat, "providerId")
            {
                let chat = Arc::clone(&kept.chat);
                inner.kept.keep(kept);
                return Ok(Some(chat));
            }
            let chat = self.read_chat(inner, id, Policy::Owner)?.map(Arc::new);
            if let (Some(chat), Some(stamp)) = (&chat, stamp) {
                inner.kept.keep(Kept { id: id.to_owned(), stamp, chat: Arc::clone(chat) });
            }
            Ok(chat)
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests fail loudly")]
mod tests {
    use aiden_json::{Value, json};

    use super::*;
    use crate::store::{AppendMeta, ChatStoreOptions, NewChat};

    fn store() -> (tempfile::TempDir, ChatStore) {
        let dir = tempfile::tempdir().unwrap();
        let chats = ChatStore::new(dir.path(), ChatStoreOptions::default());
        (dir, chats)
    }

    fn chat(chats: &ChatStore, id: &str, content: &str) {
        chats.create(NewChat { id: Some(id.to_owned()), ..NewChat::default() }).unwrap();
        say(chats, id, content);
    }

    fn say(chats: &ChatStore, id: &str, content: &str) {
        let message = json!({"role": "user", "content": content});
        chats.append_message(id, &message, AppendMeta::default()).unwrap();
    }

    fn shared(chats: &ChatStore, id: &str) -> Arc<Object> {
        chats.get_shared(id).unwrap().unwrap()
    }

    fn said(chat: &Object) -> Vec<&str> {
        let messages = chat.get("messages").and_then(Value::as_array).unwrap();
        messages.iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect()
    }

    #[test]
    fn an_unchanged_chat_is_the_same_copy_and_equals_a_plain_read() {
        let (_dir, chats) = store();
        chat(&chats, "a", "one");
        chat(&chats, "b", "two");
        let first = shared(&chats, "a");
        shared(&chats, "b");
        assert!(Arc::ptr_eq(&first, &shared(&chats, "a")));
        assert_eq!(*first, chats.get_with_image_references("a").unwrap().unwrap());
    }

    #[test]
    fn a_save_an_outside_edit_and_a_delete_show_on_the_next_read() {
        let (dir, chats) = store();
        chat(&chats, "a", "one");
        shared(&chats, "a");
        say(&chats, "a", "two");
        assert_eq!(said(&shared(&chats, "a")), ["one", "two"]);
        // An edit in place of the same length by another program.
        let path = dir.path().join("a.json");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("two", "six")).unwrap();
        assert_eq!(said(&shared(&chats, "a")), ["one", "six"]);
        chats.remove("a").unwrap();
        assert!(chats.get_shared("a").unwrap().is_none());
        assert!(chats.lock().kept.0.is_empty(), "a deleted chat is not kept");
    }

    #[test]
    fn the_kept_chats_are_bounded_by_count_and_size() {
        let (_dir, chats) = store();
        for i in 0..=KEPT_CHATS {
            chat(&chats, &format!("c{i}"), "small");
            shared(&chats, &format!("c{i}"));
        }
        assert_eq!(chats.lock().kept.0.len(), KEPT_CHATS);
        let kept = |id: &str| chats.lock().kept.0.iter().any(|kept| kept.id == id);
        assert!(!kept("c0"), "the one asked for longest ago goes first");
        let large = "x".repeat(usize::try_from(KEPT_BYTES).unwrap() / 2 + 1);
        chat(&chats, "large", &large);
        chat(&chats, "larger", &large);
        shared(&chats, "large");
        shared(&chats, "larger");
        assert!(kept("larger") && !kept("large"), "two halves and a bit don't fit");
    }
}

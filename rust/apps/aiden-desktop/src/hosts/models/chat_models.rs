//! The models recent chats were saved with, kept beside the stamp of the file each was read
//! from. A stamp costs one `stat`, so a change by anyone (this window, a turn, a bot, the
//! Electron app on the same profile, a hand edit) shows on the next read without a signal.

use std::cell::RefCell;

use aiden_chats::{ChatStore, FileStamp};
use aiden_json::{Object, Value};
use aiden_kernel::Slot;
use aiden_provider_prefs::model_selection::ChatModel;

/// Chats kept. A view asks about the open chat; turns and notices ask about a few others.
const KEPT: usize = 16;

/// The window's [`ChatModels`].
pub static CHAT_MODELS: Slot<ChatModels> = Slot::new_untracked_mut();

/// What a saved chat says about its model.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SavedChatModel {
    /// `chatOwnsModel`: not a Bot chat, and it has a message.
    pub(super) owns: bool,
    pub(super) model: ChatModel,
}

impl SavedChatModel {
    fn of(chat: &Object) -> Self {
        let text = |key: &str| chat.get(key).and_then(Value::as_str);
        let has_messages = chat.get("messages").and_then(Value::as_array).is_some_and(|messages| !messages.is_empty());
        Self {
            owns: text("botId").is_none_or(str::is_empty) && has_messages,
            model: ChatModel {
                provider_id: text("providerId").map(str::to_owned),
                model: text("model").map(str::to_owned),
                thinking_level: text("thinkingLevel").map(str::to_owned),
            },
        }
    }
}

struct Entry {
    chat_id: String,
    stamp: FileStamp,
    saved: SavedChatModel,
}

/// The kept models, in the order they were read.
#[derive(Default)]
pub struct ChatModels {
    entries: RefCell<Vec<Entry>>,
}

impl ChatModels {
    /// `chat_id`'s model as saved now; `None` when the chat isn't saved or can't be read.
    pub(super) fn get(&self, chats: &ChatStore, chat_id: &str) -> Option<SavedChatModel> {
        // Taken before the read: a write landing in between leaves an older stamp beside the
        // newer chat, which the next call reads again.
        let stamp = chats.chat_stamp(chat_id).ok().flatten();
        let mut entries = self.entries.borrow_mut();
        if let Some(entry) = entries.iter().find(|e| e.chat_id == chat_id && Some(e.stamp) == stamp) {
            return Some(entry.saved.clone());
        }
        entries.retain(|e| e.chat_id != chat_id);
        let saved = SavedChatModel::of(&chats.get_with_image_references(chat_id).ok().flatten()?);
        if let Some(stamp) = stamp {
            if entries.len() >= KEPT {
                entries.remove(0);
            }
            entries.push(Entry { chat_id: chat_id.to_owned(), stamp, saved: saved.clone() });
        }
        Some(saved)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aiden_chats::{AppendMeta, ChatStoreIo, ChatStoreOptions, NewChat};
    use aiden_json::json;

    use super::*;

    /// Counts the chat files read whole.
    #[derive(Default)]
    struct Reads(AtomicUsize);

    impl ChatStoreIo for Reads {
        fn read_file(&self, target: &Path) -> std::io::Result<String> {
            if target.file_name().is_some_and(|name| name != "index.json") {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
            std::fs::read_to_string(target)
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        chats: ChatStore,
        reads: Arc<Reads>,
        models: ChatModels,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let reads = Arc::new(Reads::default());
            let chats = ChatStore::new(dir.path(), ChatStoreOptions { io: Some(reads.clone()), ..Default::default() });
            Self { dir, chats, reads, models: ChatModels::default() }
        }

        fn chat(&self, id: &str, bot: Option<&str>) {
            let input = NewChat {
                id: Some(id.to_owned()),
                bot_id: bot.map(str::to_owned),
                provider_id: Some("acme".to_owned()),
                model: Some(format!("model-of-{id}")),
                ..NewChat::default()
            };
            self.chats.create(input).unwrap();
        }

        fn say(&self, id: &str) {
            let message = json!({"id": format!("{id}-m1"), "role": "user", "content": "Hello", "createdAt": 1});
            self.chats.append_message(id, &message, AppendMeta::default()).unwrap();
        }

        /// The model `id` owns, and how many whole reads answering took.
        fn asked(&self, id: &str) -> (Option<String>, usize) {
            let before = self.reads.0.load(Ordering::Relaxed);
            let saved = self.models.get(&self.chats, id);
            let model = saved.filter(|s| s.owns).and_then(|s| s.model.model);
            (model, self.reads.0.load(Ordering::Relaxed) - before)
        }
    }

    #[test]
    fn an_unchanged_chat_is_read_once() {
        let f = Fixture::new();
        f.chat("a", None);
        f.say("a");
        f.chat("b", None);
        f.say("b");
        assert_eq!(f.asked("a"), (Some("model-of-a".to_owned()), 1));
        assert_eq!(f.asked("a"), (Some("model-of-a".to_owned()), 0));
        // Switching to another chat and back keeps both, and never mixes them up.
        assert_eq!(f.asked("b"), (Some("model-of-b".to_owned()), 1));
        assert_eq!(f.asked("a"), (Some("model-of-a".to_owned()), 0));
        assert_eq!(f.asked("b"), (Some("model-of-b".to_owned()), 0));
    }

    #[test]
    fn every_saved_change_shows_on_the_next_read() {
        let f = Fixture::new();
        f.chat("a", None);
        assert_eq!(f.asked("a").0, None, "a chat with no message follows the app's model");
        f.say("a");
        assert_eq!(f.asked("a").0.as_deref(), Some("model-of-a"), "its first message makes it own one");
        for next in ["one", "two", "six"] {
            // Names of one length, so the file's size never tells the edits apart.
            f.chats.set_chat_model_selection("a", "acme", next, None, Some(Some("high"))).unwrap();
            assert_eq!(f.asked("a").0.as_deref(), Some(next));
        }
        assert_eq!(f.models.get(&f.chats, "a").unwrap().model.thinking_level.as_deref(), Some("high"));
        f.chats.remove("a").unwrap();
        assert_eq!(f.models.get(&f.chats, "a"), None, "a deleted chat is not remembered");
    }

    #[test]
    fn an_edit_by_another_program_shows_on_the_next_read() {
        let f = Fixture::new();
        f.chat("a", None);
        f.say("a");
        assert_eq!(f.asked("a").0.as_deref(), Some("model-of-a"));
        let path = f.dir.path().join("a.json");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("model-of-a", "model-of-z")).unwrap();
        assert_eq!(f.asked("a").0.as_deref(), Some("model-of-z"));
        std::fs::write(&path, "{ torn").unwrap();
        assert_eq!(f.models.get(&f.chats, "a"), None, "an unreadable chat owns nothing");
    }

    #[test]
    fn a_bot_chat_never_owns_its_model() {
        let f = Fixture::new();
        f.chat("bot-chat", Some("bot-1"));
        f.say("bot-chat");
        assert_eq!(f.asked("bot-chat").0, None);
        assert!(f.models.get(&f.chats, "bot-chat").is_some(), "though what it was saved with is known");
    }

    #[test]
    fn the_kept_chats_are_bounded() {
        let f = Fixture::new();
        for i in 0..=KEPT {
            let id = format!("chat-{i}");
            f.chat(&id, None);
            f.say(&id);
            f.asked(&id);
        }
        assert_eq!(f.models.entries.borrow().len(), KEPT);
        assert_eq!(f.asked("chat-0"), (Some("model-of-chat-0".to_owned()), 1), "the oldest is read again");
    }
}

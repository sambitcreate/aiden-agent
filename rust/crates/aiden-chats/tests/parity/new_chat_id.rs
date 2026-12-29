//! Rust-only: the id the store gives a new chat.

use std::sync::Arc;

use aiden_chats::{ChatStore, ChatStoreOptions, NewChat};

use crate::support::{Scratch, id};

/// `newChatUuid` in `create` and `copyVisibleHistory` (chat-store-core.ts:2390): an id that a chat's
/// helpers would be refused under is not given to a new chat or to a copy.
#[test]
fn a_new_chat_and_a_copy_get_an_id_their_helpers_may_use() {
    #[derive(Default)]
    struct Counting(std::sync::atomic::AtomicU64);
    impl aiden_core::IdSource for Counting {
        fn uuid(&self) -> String {
            format!("id-{}", self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
        }
    }
    let scratch = Scratch::new("aiden-chat-safe-ids-");
    let store = ChatStore::new(
        scratch.path(),
        ChatStoreOptions {
            ids: Some(Arc::new(Counting::default())),
            is_safe_chat_id: Some(|id| id.ends_with('7')),
            ..ChatStoreOptions::default()
        },
    );
    let chat = store.create(NewChat { workspace_id: Some("workspace-1".into()), ..NewChat::default() }).unwrap();
    assert!(id(&chat).ends_with('7'), "{}", id(&chat));
    let copy = store.copy_visible_history(&id(&chat), "workspace-1", None).unwrap();
    assert!(id(&copy).ends_with('7') && id(&copy) != id(&chat), "{}", id(&copy));
}

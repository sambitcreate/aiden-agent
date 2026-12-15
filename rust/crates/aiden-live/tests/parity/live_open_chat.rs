//! port-of: renderer/lib/live-open-chat.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_live::live_open_chat::{LiveOpenChatSnapshot, LiveOpenChatStore};

fn chat(chat_id: &str) -> LiveOpenChatSnapshot {
    LiveOpenChatSnapshot {
        chat_id: chat_id.to_owned(),
        title: format!("Chat {chat_id}"),
        workspace_id: None,
        busy: false,
        stream_id: None,
    }
}

/// ts: the newest pane is the open chat, and closing it falls back to the pane still mounted
#[test]
fn the_newest_pane_is_the_open_chat_and_closing_it_falls_back_to_the_pane_still_mounted() {
    let mut store = LiveOpenChatStore::new();
    let older = 1u64;
    let newer = 2u64;
    store.publish(older, chat("a"));
    store.publish(newer, chat("b"));
    assert_eq!(store.get().map(|snapshot| snapshot.chat_id.as_str()), Some("b"));
    let mut busy = chat("a");
    busy.busy = true;
    store.publish(older, busy.clone());
    assert_eq!(store.get().map(|snapshot| snapshot.chat_id.as_str()), Some("b"));
    store.clear(newer);
    assert_eq!(store.get(), Some(&busy), "the older pane's latest state shows");
    store.clear(older);
    assert!(store.get().is_none());
}

/// ts: listeners hear a change only when the open chat really changes
#[test]
fn listeners_hear_a_change_only_when_the_open_chat_really_changes() {
    let mut store = LiveOpenChatStore::new();
    let changes = Arc::new(AtomicUsize::new(0));
    let changes_clone = Arc::clone(&changes);
    store.subscribe(Arc::new(move || {
        changes_clone.fetch_add(1, Ordering::SeqCst);
    }));
    let pane = 7u64;
    store.publish(pane, chat("a"));
    store.publish(pane, chat("a"));
    assert_eq!(changes.load(Ordering::SeqCst), 1);
    let mut renamed = chat("a");
    renamed.title = "Renamed".to_owned();
    store.publish(pane, renamed);
    assert_eq!(changes.load(Ordering::SeqCst), 2);
    store.clear(99);
    assert_eq!(changes.load(Ordering::SeqCst), 2);
    store.clear(pane);
    assert_eq!(changes.load(Ordering::SeqCst), 3);
}

//! port-of: renderer/main/bots/use-bot-sidebar-preferences.test.tsx

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use aiden_feature_bots::sidebar_preferences::{
    BOT_SIDEBAR_PREFERENCES_KEY, BotSidebarPreferencesStore, SidebarPreferencesStorage,
};
use serde_json::Value;

#[derive(Default)]
struct StubStorageInner {
    data: HashMap<String, String>,
    writes: usize,
    fail_writes: bool,
}

struct StubStorage {
    inner: Rc<RefCell<StubStorageInner>>,
}

impl StubStorage {
    fn new() -> Self {
        Self { inner: Rc::new(RefCell::new(StubStorageInner::default())) }
    }

    fn fail_writes(&self, fail: bool) {
        self.inner.borrow_mut().fail_writes = fail;
    }

    fn writes(&self) -> usize {
        self.inner.borrow().writes
    }

    fn stored(&self) -> Value {
        let raw = self.inner.borrow().data.get(BOT_SIDEBAR_PREFERENCES_KEY).cloned();
        serde_json::from_str(&raw.unwrap_or_else(|| "null".to_owned())).expect("stored json")
    }

    fn put(&self, key: &str, value: &str) {
        self.inner.borrow_mut().data.insert(key.to_owned(), value.to_owned());
    }

    fn has(&self, key: &str) -> bool {
        self.inner.borrow().data.contains_key(key)
    }
}

impl SidebarPreferencesStorage for StubStorage {
    fn get_item(&self, key: &str) -> Option<String> {
        self.inner.borrow().data.get(key).cloned()
    }

    fn set_item(&self, key: &str, value: &str) -> Result<(), String> {
        if self.inner.borrow().fail_writes {
            return Err("quota".to_owned());
        }
        let mut inner = self.inner.borrow_mut();
        inner.writes += 1;
        inner.data.insert(key.to_owned(), value.to_owned());
        Ok(())
    }
}

fn store_with(stub: &StubStorage, now: i64) -> BotSidebarPreferencesStore {
    let storage: Rc<dyn SidebarPreferencesStorage> = Rc::new(StubStorage { inner: Rc::clone(&stub.inner) });
    BotSidebarPreferencesStore::new(storage, Rc::new(move || now))
}

/// ts: a storage that refuses writes still updates the preferences for this session
#[test]
fn a_storage_that_refuses_writes_still_updates_the_preferences_for_this_session() {
    let stub = StubStorage::new();
    let mut store = store_with(&stub, 1_000);
    stub.fail_writes(true);
    let _ignored = store.mount(|| {});
    store.toggle_pin("b1");
    assert_eq!(store.snapshot().pinned_bot_id.as_deref(), Some("b1"));
    assert!(!stub.has(BOT_SIDEBAR_PREFERENCES_KEY));
    store.toggle_pin("b1");
    assert_eq!(store.snapshot().pinned_bot_id, None, "toggling the pinned Bot unpins it");
}

/// ts: a record written by another window is picked up on the storage event
#[test]
fn a_record_written_by_another_window_is_picked_up_on_the_storage_event() {
    let stub = StubStorage::new();
    let mut store = store_with(&stub, 100);
    let _ignored = store.mount(|| {});
    assert_eq!(store.snapshot().pinned_bot_id, None);
    stub.put(BOT_SIDEBAR_PREFERENCES_KEY, r#"{"version":1,"since":5,"pinnedBotId":"b9","lastViewed":{"b9":10}}"#);
    store.storage_event(Some(BOT_SIDEBAR_PREFERENCES_KEY));
    let preferences = store.snapshot();
    assert_eq!(preferences.pinned_bot_id.as_deref(), Some("b9"));
    assert_eq!(preferences.last_viewed.get("b9"), Some(&10));
}

/// ts: the start time is written once on mount and not rewritten by actions that change nothing
#[test]
fn the_start_time_is_written_once_on_mount_and_not_rewritten_by_actions_that_change_nothing() {
    let stub = StubStorage::new();
    let mut store = store_with(&stub, 1_000);
    let (_preferences, first_id) = store.mount_subscribed(|| {});
    assert_eq!(stub.writes(), 1);
    let stored = stub.stored();
    let since = stored.get("since").and_then(Value::as_i64).expect("numeric since");
    store.forget("b1");
    store.prune(&["b1".to_owned()].into_iter().collect());
    assert_eq!(stub.writes(), 1, "forgetting and pruning a Bot with nothing stored write nothing");
    store.unsubscribe(first_id);
    let mut second = store_with(&stub, 2_000);
    let _ignored = second.mount(|| {});
    assert_eq!(stub.writes(), 1, "a later mount finds the stored record");
    assert_eq!(stub.stored().get("since").and_then(Value::as_i64), Some(since));
}

/// ts: pruning with no live Bots keeps the pin, and pruning with live Bots drops a deleted one
#[test]
fn pruning_with_no_live_bots_keeps_the_pin_and_pruning_with_live_bots_drops_a_deleted_one() {
    let stub = StubStorage::new();
    let mut store = store_with(&stub, 1_000);
    let _ignored = store.mount(|| {});
    store.toggle_pin("b1");
    store.prune(&std::collections::HashSet::new());
    assert_eq!(store.snapshot().pinned_bot_id.as_deref(), Some("b1"));
    store.prune(&["b2".to_owned()].into_iter().collect());
    assert_eq!(store.snapshot().pinned_bot_id, None);
    assert_eq!(stub.stored().get("pinnedBotId"), Some(&Value::Null));
}

/// ts: the gated preferences read and write nothing until enabled, then follow every change
#[test]
fn the_gated_preferences_read_and_write_nothing_until_enabled_then_follow_every_change() {
    let stub = StubStorage::new();
    let mut store = store_with(&stub, 1_000);
    let renders = Rc::new(Cell::new(0usize));
    // Disabled caller: no subscription, no snapshot, no record.
    let disabled = store.preferences_when_watched(
        false,
        Some(Box::new({
            let renders = Rc::clone(&renders);
            move || renders.set(renders.get() + 1)
        })),
    );
    assert!(disabled.is_none(), "a disabled caller reads nothing");
    assert_eq!(stub.writes(), 0, "a person who never enables it gets no stored record");
    let before = renders.get();
    store.mark_viewed("b1", Some(5));
    assert_eq!(renders.get(), before, "a Bot visit doesn't re-render a disabled caller");

    // Enabling reads the current record and subscribes.
    let (enabled, id) = store
        .preferences_when_watched(
            true,
            Some(Box::new({
                let renders = Rc::clone(&renders);
                move || renders.set(renders.get() + 1)
            })),
        )
        .expect("enabled preferences");
    assert!(id.is_some(), "enabling subscribes to changes");
    assert!(enabled.last_viewed.contains_key("b1"), "enabling reads the current record");
    store.mark_reply_seen("b2", Some(40));
    let preferences = store.snapshot();
    assert_eq!(preferences.seen_reply_at.get("b2"), Some(&40));
    assert_eq!(preferences.last_viewed.get("b2"), None, "marking a reply read is not a view");
}

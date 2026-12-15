//! port-of: renderer/lib/bot-notifications-sync.test.ts

use std::collections::BTreeMap;

use aiden_json::{Value, json};
use aiden_shared::bots::local_pending::{PendingKeyValueStore, assert_bot_can_save_pending_changes};
use aiden_shared::bots::notifications_sync::{BotQueryCache, invalidate_for_bots_changed};

struct MemoryPendingStore {
    values: BTreeMap<String, String>,
}

impl MemoryPendingStore {
    fn new() -> Self {
        Self { values: BTreeMap::new() }
    }
}

impl PendingKeyValueStore for MemoryPendingStore {
    fn keys(&self) -> Vec<String> {
        self.values.keys().cloned().collect()
    }

    fn get(&self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }

    fn set(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_owned(), value.to_owned());
    }

    fn remove(&mut self, key: &str) {
        self.values.remove(key);
    }
}

fn seeded() -> BotQueryCache {
    let mut cache = BotQueryCache::new();
    cache.set_query_data(&["bot-routines", "bot-a"], json!([{"id": "morning", "enabled": true}]));
    cache.set_query_data(&["bot-routines", "bot-b"], json!([{"id": "evening", "enabled": true}]));
    cache
}

fn stale(cache: &BotQueryCache, bot_id: &str) -> bool {
    cache.is_invalidated(&["bot-routines", bot_id]) == Some(true)
}

fn changed(payload: Value) -> Value {
    payload
}

/// ts: a routine change re-reads that Bot's Routines panel only
#[test]
fn a_routine_change_re_reads_that_bots_routines_panel_only() {
    // What scheduled-bot-routines-main broadcasts when a Bot pauses a routine
    // or a phone accepts or edits one.
    let mut cache = seeded();
    let mut pending = MemoryPendingStore::new();
    invalidate_for_bots_changed(&mut cache, &mut pending, &changed(json!({"botId": "bot-a", "routineId": "morning"})));
    assert!(stale(&cache, "bot-a"));
    assert!(!stale(&cache, "bot-b"));
}

/// ts: a change naming no Bot re-reads every Routines panel
#[test]
fn a_change_naming_no_bot_re_reads_every_routines_panel() {
    let mut cache = seeded();
    let mut pending = MemoryPendingStore::new();
    cache.set_query_data(&["settings"], json!({"botMessaging": true}));
    invalidate_for_bots_changed(&mut cache, &mut pending, &json!({}));
    assert!(stale(&cache, "bot-a"));
    assert!(stale(&cache, "bot-b"));
    assert_eq!(cache.is_invalidated(&["settings"]), Some(true), "a phone's global switch change re-reads settings");
}

/// ts: a session state change leaves routines alone
#[test]
fn a_session_state_change_leaves_routines_alone() {
    let mut cache = seeded();
    let mut pending = MemoryPendingStore::new();
    cache.set_query_data(&["settings"], json!({"botMessaging": true}));
    invalidate_for_bots_changed(&mut cache, &mut pending, &json!({"botId": "bot-a", "session": {"state": "working"}}));
    assert!(!stale(&cache, "bot-a"));
    assert_eq!(cache.is_invalidated(&["settings"]), Some(false));
}

/// ts: only an explicit host deletion receipt erases that Bot's pending changes and fences late callbacks
#[test]
fn only_an_explicit_host_deletion_receipt_erases_that_bots_pending_changes_and_fences_late_callbacks() {
    let mut pending = MemoryPendingStore::new();
    let own = [
        "aiden:open-work:pending:bot-a:nonce",
        "aiden:pending-connector-watch:bot-a",
        "aiden:routine-model:pending:bot-a:routine:nonce",
        "aiden:bot-resume:pending:bot-a:nonce",
    ];
    let other = "aiden:open-work:pending:bot-b:nonce";
    for name in own.iter().copied().chain(std::iter::once(other)) {
        pending.set(name, "saved data");
    }
    let mut cache = seeded();
    invalidate_for_bots_changed(&mut cache, &mut pending, &json!({"botId": "bot-a"}));
    assert!(own.iter().all(|name| pending.get(name).as_deref() == Some("saved data")));
    invalidate_for_bots_changed(&mut cache, &mut pending, &json!({"botId": "bot-a", "deleted": true}));
    assert!(own.iter().all(|name| pending.get(name).is_none()));
    assert_eq!(pending.get(other).as_deref(), Some("saved data"));
    let error = assert_bot_can_save_pending_changes(&pending, "bot-a").unwrap_err();
    assert!(error.contains("deleted"));
    assert!(assert_bot_can_save_pending_changes(&pending, "bot-b").is_ok());
}

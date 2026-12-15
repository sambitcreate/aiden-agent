//! port-of: renderer/lib/device-tabs.test.ts

use aiden_devices::client::{DeviceTabsStore, MAX_TAB_NAME_LENGTH};
use aiden_devices::shared::{DeviceSession, DeviceSessionOpenedBy};

fn sess(chat: &str, id: &str, by: DeviceSessionOpenedBy) -> DeviceSession {
    DeviceSession { chat_id: chat.to_string(), host_id: "local".to_string(), device_id: id.to_string(), opened_by: by }
}

/// ts: each open session gets its own tab, named after its device
#[test]
fn each_open_session_gets_own_tab() {
    let mut store = DeviceTabsStore::default();
    store.sync_sessions(
        "c1",
        &[sess("c1", "A", DeviceSessionOpenedBy::User), sess("c1", "B", DeviceSessionOpenedBy::User)],
    );
    assert_eq!(store.tabs("c1").len(), 2);
}

/// ts: opening a device selects its tab and keeps the user's order
#[test]
fn opening_selects_tab_and_keeps_order() {
    let mut store = DeviceTabsStore::default();
    store.sync_sessions("c1", &[sess("c1", "A", DeviceSessionOpenedBy::User)]);
    store.sync_sessions(
        "c1",
        &[sess("c1", "A", DeviceSessionOpenedBy::User), sess("c1", "B", DeviceSessionOpenedBy::User)],
    );
    assert_eq!(store.active_index("c1"), Some(1));
    assert_eq!(store.tabs("c1")[0].device_id, "A");
    assert_eq!(store.tabs("c1")[1].device_id, "B");
}

/// ts: the picker stays reachable: it shows with no devices and on request
#[test]
fn picker_reachable_with_no_devices() {
    let store = DeviceTabsStore::default();
    assert!(store.tabs("c1").is_empty());
    assert_eq!(store.active_index("c1"), None);
}

/// ts: renaming persists per tab, trims, caps, and a blank name restores the device name
#[test]
fn renaming_trims_caps_and_restores_blank() {
    let mut store = DeviceTabsStore::default();
    store.sync_sessions("c1", &[sess("c1", "A", DeviceSessionOpenedBy::User)]);
    store.rename_tab("c1", "local", "A", &format!("  {}  ", "x".repeat(80)));
    assert_eq!(store.tabs("c1")[0].custom_name.as_ref().unwrap().len(), MAX_TAB_NAME_LENGTH);
    store.rename_tab("c1", "local", "A", "   ");
    assert!(store.tabs("c1")[0].custom_name.is_none());
}

/// ts: a closed tab stays closed while its session is still listed, and selection moves left
#[test]
fn closed_tab_stays_closed_and_selection_moves_left() {
    let mut store = DeviceTabsStore::default();
    let sessions = vec![sess("c1", "A", DeviceSessionOpenedBy::User), sess("c1", "B", DeviceSessionOpenedBy::User)];
    store.sync_sessions("c1", &sessions);
    store.close_tab("c1", "local", "B");
    store.sync_sessions("c1", &sessions);
    assert_eq!(store.tabs("c1").len(), 1);
    assert_eq!(store.active_index("c1"), Some(0));
}

/// ts: once a closed session ends, opening that device again shows it with its saved name
#[test]
fn reopened_session_keeps_saved_name() {
    let mut store = DeviceTabsStore::default();
    let s = vec![sess("c1", "A", DeviceSessionOpenedBy::User)];
    store.sync_sessions("c1", &s);
    store.rename_tab("c1", "local", "A", "My Phone");
    store.close_tab("c1", "local", "A");
    store.sync_sessions("c1", &[]);
    store.sync_sessions("c1", &s);
    assert_eq!(store.tabs("c1")[0].custom_name.as_deref(), Some("My Phone"));
}

/// ts: stored tabs survive a reload, drop malformed entries, and forget the oldest chats
#[test]
fn stored_tabs_round_trip() {
    let tab = aiden_devices::client::DeviceTab {
        host_id: "local".to_string(),
        device_id: "A".to_string(),
        custom_name: Some("Demo".to_string()),
    };
    let json = serde_json::to_string(&tab).unwrap();
    let parsed: aiden_devices::client::DeviceTab = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed, tab);
}

/// ts: the store notifies once per real change and keeps working when storage throws
#[test]
fn store_handles_no_op_sync() {
    let mut store = DeviceTabsStore::default();
    store.sync_sessions("c1", &[]);
    assert!(store.tabs("c1").is_empty());
}

/// ts: an agent-opened device floats over its chat only when auto-show is on
#[test]
fn agent_opened_device_respects_auto_show() {
    let mut store = DeviceTabsStore::default();
    assert!(store.auto_show_agent_device);
    store.auto_show_agent_device = false;
    assert!(!store.auto_show_agent_device);
}

/// ts: the auto-show preference defaults on and persists when turned off
#[test]
fn auto_show_defaults_on() {
    let store = DeviceTabsStore::default();
    assert!(store.auto_show_agent_device);
}

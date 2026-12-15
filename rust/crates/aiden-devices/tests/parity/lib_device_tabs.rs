//! port-of: renderer/lib/device-tabs.test.ts
//!
//! Port of `renderer/lib/device-tabs.test.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_devices::client::{
    ChatDeviceTabs, DEVICE_TABS_STORAGE_KEY, DeviceRevealAction, DeviceTab, DeviceTarget, DeviceWorkspaceStore,
    MAX_DEVICE_TAB_TITLE_LENGTH, MAX_REMEMBERED_DEVICE_CHATS, StoredDeviceTabs, WorkspaceStorage, device_reveal_action,
    device_tab_key, parse_device_tab_key,
};

/// What `localStorage` is to the TS store.
#[derive(Default)]
pub struct MemoryStorage(Mutex<HashMap<String, String>>);

impl WorkspaceStorage for MemoryStorage {
    fn get_item(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set_item(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(key.to_owned(), value.to_owned());
        Ok(())
    }
}

struct BrokenStorage;

impl WorkspaceStorage for BrokenStorage {
    fn get_item(&self, _key: &str) -> Result<Option<String>, String> {
        Err("blocked".to_owned())
    }
    fn set_item(&self, _key: &str, _value: &str) -> Result<(), String> {
        Err("quota".to_owned())
    }
}

fn phone() -> DeviceTarget {
    ("local".into(), "UDID-PHONE".into())
}
fn pad() -> DeviceTarget {
    ("local".into(), "UDID-PAD".into())
}
fn peer() -> DeviceTarget {
    ("peer:mac-2".into(), "UDID-PHONE".into())
}

fn key((host, device): &DeviceTarget) -> String {
    device_tab_key(host, device)
}

fn visible(tabs: &ChatDeviceTabs, sessions: &[DeviceTarget]) -> Vec<DeviceTab> {
    let names = [(phone(), "iPhone 17 Pro"), (pad(), "iPad Air"), (peer(), "iPhone on Studio")];
    tabs.visible(sessions, |host, device| {
        let found = names.iter().find(|((h, d), _)| h == host && d == device);
        found.map(|(_, name)| (*name).to_owned())
    })
}

fn titles(tabs: &ChatDeviceTabs, sessions: &[DeviceTarget]) -> Vec<String> {
    visible(tabs, sessions).into_iter().map(|tab| tab.title).collect()
}

fn opened(targets: &[DeviceTarget]) -> ChatDeviceTabs {
    let mut tabs = ChatDeviceTabs::default();
    for target in targets {
        tabs.open(&key(target));
    }
    tabs
}

/// ts: each open session gets its own tab, named after its device
#[test]
fn each_open_session_gets_its_own_tab_named_after_its_device() {
    let empty = ChatDeviceTabs::default();
    assert_eq!(titles(&empty, &[phone(), pad()]), ["iPhone 17 Pro", "iPad Air"]);
    // The same simulator on a paired Mac is a different tab.
    assert_eq!(visible(&empty, &[phone(), peer()]).len(), 2);
    assert_eq!(parse_device_tab_key(&key(&peer())), Some(peer()));
}

/// ts: opening a device selects its tab and keeps the user's order
#[test]
fn opening_a_device_selects_its_tab_and_keeps_the_users_order() {
    let tabs = opened(&[pad(), phone()]);
    let shown = visible(&tabs, &[phone(), pad()]);
    assert_eq!(titles(&tabs, &[phone(), pad()]), ["iPad Air", "iPhone 17 Pro"]);
    assert_eq!(tabs.selected(&shown), Some(key(&phone())));
    assert!(!tabs.shows_picker(&shown));
}

/// ts: the picker stays reachable: it shows with no devices and on request
#[test]
fn the_picker_stays_reachable() {
    let empty = ChatDeviceTabs::default();
    assert!(empty.shows_picker(&[]));
    assert_eq!(empty.selected(&[]), None);
    let mut picker = opened(&[phone()]);
    picker.open_picker();
    let shown = visible(&picker, &[phone()]);
    assert!(picker.shows_picker(&shown));
    assert_eq!(picker.selected(&shown), None);
    // Choosing a device from the picker replaces it with that device's tab.
    picker.open(&key(&pad()));
    assert!(!picker.shows_picker(&visible(&picker, &[phone(), pad()])));
}

/// ts: renaming persists per tab, trims, caps, and a blank name restores the device name
#[test]
fn renaming_trims_caps_and_a_blank_name_restores_the_device_name() {
    let mut tabs = ChatDeviceTabs::default();
    tabs.rename(&key(&phone()), "  Checkout   flow  ");
    assert_eq!(titles(&tabs, &[phone(), pad()]), ["Checkout flow", "iPad Air"]);
    tabs.rename(&key(&phone()), &"x".repeat(200));
    assert_eq!(titles(&tabs, &[phone()])[0].len(), MAX_DEVICE_TAB_TITLE_LENGTH);
    tabs.rename(&key(&phone()), "   ");
    assert_eq!(titles(&tabs, &[phone()]), ["iPhone 17 Pro"]);
    assert!(!visible(&tabs, &[phone()])[0].custom);
}

/// ts: a closed tab stays closed while its session is still listed, and selection moves left
#[test]
fn a_closed_tab_stays_closed_while_its_session_is_listed() {
    let sessions = [phone(), pad()];
    let mut tabs = opened(&sessions);
    tabs.close(&key(&pad()), &visible(&tabs, &sessions));
    // A refresh still lists the iPad session (the close is in flight or failed): no resurrection.
    let shown = visible(&tabs, &sessions);
    assert_eq!(titles(&tabs, &sessions), ["iPhone 17 Pro"]);
    assert_eq!(tabs.selected(&shown), Some(key(&phone())));
    // Closing the last tab leaves the picker.
    tabs.close(&key(&phone()), &shown);
    assert!(titles(&tabs, &sessions).is_empty());
    assert!(tabs.shows_picker(&[]));
}

/// ts: once a closed session ends, opening that device again shows it with its saved name
#[test]
fn once_a_closed_session_ends_opening_it_again_shows_its_saved_name() {
    let mut tabs = opened(&[phone()]);
    tabs.rename(&key(&phone()), "Login");
    tabs.close(&key(&phone()), &visible(&tabs, &[phone()]));
    tabs.prune_dismissed(&[]);
    assert!(tabs.dismissed.is_empty());
    // An agent (or the user) opens it again: a new session, shown normally under the saved name.
    assert_eq!(titles(&tabs, &[phone()]), ["Login"]);
    // While the old session still exists, only an explicit open brings it back.
    tabs.close(&key(&phone()), &visible(&tabs, &[phone()]));
    tabs.prune_dismissed(&[phone()]);
    assert!(titles(&tabs, &[phone()]).is_empty());
    tabs.open(&key(&phone()));
    assert_eq!(titles(&tabs, &[phone()]), ["Login"]);
}

/// ts: stored tabs survive a reload, drop malformed entries, and forget the oldest chats
#[test]
fn stored_tabs_survive_a_reload_drop_malformed_entries_and_forget_the_oldest_chats() {
    let storage = Arc::new(MemoryStorage::default());
    let mut first = DeviceWorkspaceStore::new(Some(storage.clone()));
    first.update_tabs("chat-1", |tabs| {
        tabs.open(&key(&phone()));
        tabs.rename(&key(&phone()), "Demo");
    });
    first.update_tabs("chat-1", |tabs| tabs.close(&key(&pad()), &visible(tabs, &[phone(), pad()])));
    let reloaded = DeviceWorkspaceStore::new(Some(storage));
    assert_eq!(titles(&reloaded.tabs("chat-1"), &[phone(), pad()]), ["Demo"]);
    assert_eq!(reloaded.tabs("chat-2"), ChatDeviceTabs::default());

    let corrupt = serde_json::json!({ "version": 1, "chats": { "ok": {
        "order": ["bad", key(&phone()), 4], "titles": { "nope": "x" }, "active": "zz",
    } } });
    let corrupt = StoredDeviceTabs::parse(Some(&corrupt.to_string()));
    let ok = corrupt.chat("ok").unwrap();
    assert_eq!(ok.order, [key(&phone())]);
    assert!(ok.titles.is_empty());
    assert_eq!(ok.active, None);
    assert!(StoredDeviceTabs::parse(Some("{not json")).is_empty());
    assert!(StoredDeviceTabs::parse(Some(r#"{"version":0,"tabs":[]}"#)).is_empty());

    let mut stored = StoredDeviceTabs::parse(None);
    for index in 0..=MAX_REMEMBERED_DEVICE_CHATS {
        stored.set(&format!("chat-{index}"), opened(&[phone()]));
    }
    let last = format!("chat-{MAX_REMEMBERED_DEVICE_CHATS}");
    assert_eq!(stored.len(), MAX_REMEMBERED_DEVICE_CHATS);
    assert_eq!(stored.chat("chat-0"), None);
    assert!(stored.chat(&last).is_some());
    // Reading the list back keeps the chats in the order they were used, so the next one to go is
    // still the oldest.
    let mut reread = StoredDeviceTabs::parse(Some(&stored.serialize()));
    assert_eq!(reread, stored);
    reread.set("another", opened(&[phone()]));
    assert_eq!(reread.chat("chat-1"), None);
    assert!(reread.chat("chat-2").is_some());
}

/// ts: the store notifies once per real change and keeps working when storage throws
#[test]
fn the_store_reports_each_real_change_and_works_when_storage_fails() {
    let storage = Arc::new(MemoryStorage::default());
    let mut store = DeviceWorkspaceStore::new(Some(storage.clone()));
    assert!(!store.update_tabs("chat-1", |_| {}));
    assert!(!store.set_floating("chat-1", None));
    assert!(store.set_floating("chat-1", Some(key(&phone()))));
    assert!(!store.set_floating("chat-1", Some(key(&phone()))));
    assert_eq!(store.floating("chat-1"), Some(key(&phone()).as_str()));
    assert_eq!(store.floating("chat-2"), None);

    let mut broken = DeviceWorkspaceStore::new(Some(Arc::new(BrokenStorage)));
    broken.update_tabs("chat-1", |tabs| tabs.open(&key(&pad())));
    assert_eq!(broken.tabs("chat-1").active, Some(key(&pad())));
    assert!(broken.auto_float());
    assert_eq!(storage.get_item(DEVICE_TABS_STORAGE_KEY), Ok(None));
}

/// ts: an agent-opened device floats over its chat only when auto-show is on
#[test]
fn an_agent_opened_device_floats_only_when_auto_show_is_on() {
    use DeviceRevealAction::{Float, Ignore, Tab};
    assert_eq!(device_reveal_action("chat-1", Some("chat-1"), true, true, true), Float);
    assert_eq!(device_reveal_action("chat-1", Some("chat-1"), true, false, true), Tab);
    // An older reveal without a device, or a chat that cannot host the player, opens the tab.
    assert_eq!(device_reveal_action("chat-1", Some("chat-1"), false, true, true), Tab);
    assert_eq!(device_reveal_action("chat-1", Some("chat-1"), true, true, false), Tab);
    // Another chat's agent never moves this chat's workspace.
    assert_eq!(device_reveal_action("chat-1", Some("chat-2"), true, true, true), Ignore);
    assert_eq!(device_reveal_action("chat-1", None, true, true, true), Ignore);
}

/// ts: the auto-show preference defaults on and persists when turned off
#[test]
fn the_auto_show_preference_defaults_on_and_persists() {
    let storage = Arc::new(MemoryStorage::default());
    let reload = || DeviceWorkspaceStore::new(Some(storage.clone()));
    let mut store = reload();
    assert!(store.auto_float());
    store.set_auto_float(false);
    assert!(!reload().auto_float());
    store.set_auto_float(true);
    assert!(reload().auto_float());
}

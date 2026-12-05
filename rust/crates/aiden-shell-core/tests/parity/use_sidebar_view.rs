//! port-of: renderer/lib/use-sidebar-view.test.tsx
//!
//! The React hooks are views over `SidebarPreferencesStore`: a hook render is `read()`, its
//! subscription is `subscribe`, and another window's `storage` event is `on_storage_event`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_json::Value;
use aiden_shell_core::sidebar::{
    SIDEBAR_PREFERENCES_KEY, SidebarChatSort, SidebarPreferences, SidebarPreferencesPatch, SidebarPreferencesStore,
    SidebarView,
};
use aiden_shell_core::storage::{KeyValueStorage, StorageError};

#[derive(Default)]
struct StubStorage {
    data: RefCell<std::collections::BTreeMap<String, String>>,
    writes: Cell<u32>,
    fail_writes: Cell<bool>,
}

impl StubStorage {
    fn put(&self, raw: &str) {
        self.data.borrow_mut().insert(SIDEBAR_PREFERENCES_KEY.into(), raw.into());
    }
    fn stored(&self) -> Value {
        self.data.borrow().get(SIDEBAR_PREFERENCES_KEY).map_or(Value::Null, |raw| aiden_json::parse(raw).unwrap())
    }
}

impl KeyValueStorage for StubStorage {
    fn get_item(&self, key: &str) -> Result<Option<String>, StorageError> {
        Ok(self.data.borrow().get(key).cloned())
    }
    fn set_item(&self, key: &str, value: &str) -> Result<(), StorageError> {
        if self.fail_writes.get() {
            return Err(StorageError("quota".into()));
        }
        self.writes.set(self.writes.get() + 1);
        self.data.borrow_mut().insert(key.into(), value.into());
        Ok(())
    }
    fn remove_item(&self, key: &str) -> Result<(), StorageError> {
        self.data.borrow_mut().remove(key);
        Ok(())
    }
}

fn setup() -> (Rc<StubStorage>, SidebarPreferencesStore) {
    let stub = Rc::new(StubStorage::default());
    let storage: Rc<dyn KeyValueStorage> = stub.clone();
    (stub, SidebarPreferencesStore::new(Some(storage)))
}

/// Another window writing the whole record, then its `storage` event arriving here.
fn other_window_writes(stub: &StubStorage, store: &mut SidebarPreferencesStore, record: &Value) {
    stub.put(&aiden_json::to_string(record));
    store.on_storage_event(Some(SIDEBAR_PREFERENCES_KEY));
}

fn with(stored: &Value, key: &str, value: Value) -> Value {
    let mut next = stored.clone();
    next.as_object_mut().unwrap().insert(key, value);
    next
}

/// ts: two consumers of the view stay in step within the window
#[test]
fn two_consumers_stay_in_step() {
    let (stub, mut store) = setup();
    let renders = Rc::new(Cell::new(0));
    let menu = renders.clone();
    store.subscribe(move || menu.set(menu.get() + 1));
    store.subscribe(|| {});
    assert_eq!(store.read().view, SidebarView::Projects);
    store.set_view(SidebarView::Inbox);
    assert_eq!(renders.get(), 1, "the other consumer re-renders");
    assert_eq!(store.read().view, SidebarView::Inbox);
    assert_eq!(stub.stored().get("view").and_then(Value::as_str), Some("inbox"));
}

/// ts: another window's view change arrives on its storage event
#[test]
fn other_window_view_change_arrives() {
    let (stub, mut store) = setup();
    let renders = Rc::new(Cell::new(0));
    let seen = renders.clone();
    store.subscribe(move || seen.set(seen.get() + 1));
    assert_eq!(store.read().view, SidebarView::Projects);
    other_window_writes(&stub, &mut store, &aiden_json::json!({ "view": "recent" }));
    assert_eq!(renders.get(), 1);
    assert_eq!(store.read().view, SidebarView::Recent);
}

/// ts: a write keeps fields another window changed, even before its storage event lands
#[test]
fn write_keeps_other_window_fields() {
    let (stub, mut store) = setup();
    stub.put(r#"{"view":"projects","chatSort":"last_activity"}"#);
    store.subscribe(|| {});
    assert_eq!(store.read().chat_sort, SidebarChatSort::LastActivity);
    // Another window changes the chat sort; its event has not arrived yet.
    stub.put(r#"{"view":"projects","chatSort":"created"}"#);
    store.set_view(SidebarView::Recent);
    assert_eq!(stub.stored().get("view").and_then(Value::as_str), Some("recent"));
    assert_eq!(stub.stored().get("chatSort").and_then(Value::as_str), Some("created"));

    store.set_working_shelf_collapsed(true);
    let stored = stub.stored();
    assert_eq!(
        (
            stored.get("view").and_then(Value::as_str),
            stored.get("chatSort").and_then(Value::as_str),
            stored.get("workingShelfCollapsed").and_then(Value::as_bool)
        ),
        (Some("recent"), Some("created"), Some(true))
    );
}

/// ts: the Working shelf state is stored and shared across windows
#[test]
fn working_shelf_shared() {
    let (stub, mut store) = setup();
    store.subscribe(|| {});
    assert!(!store.read().working_shelf_collapsed);
    store.set_working_shelf_collapsed(true);
    assert!(store.read().working_shelf_collapsed);
    let next = with(&stub.stored(), "workingShelfCollapsed", Value::Bool(false));
    other_window_writes(&stub, &mut store, &next);
    assert!(!store.read().working_shelf_collapsed);
}

/// ts: a patch prunes removed local workspaces, and a write that changes nothing is skipped
#[test]
fn patch_prunes_and_noop_skips() {
    let (stub, mut store) = setup();
    stub.put(r#"{"expandedWorkspaceIds":["alpha","gone"],"projectOrder":["local:gone","studio:p"]}"#);
    let valid = vec!["alpha".to_owned()];
    store.write(&SidebarPreferencesPatch::default(), Some(&valid));
    assert_eq!(aiden_json::to_string(stub.stored().get("expandedWorkspaceIds").unwrap()), r#"["alpha"]"#);
    assert_eq!(aiden_json::to_string(stub.stored().get("projectOrder").unwrap()), r#"["studio:p"]"#);
    let writes = stub.writes.get();
    let chat_sort = store.read().chat_sort;
    store.write(&SidebarPreferencesPatch { chat_sort: Some(chat_sort), ..Default::default() }, Some(&valid));
    assert_eq!(stub.writes.get(), writes);
}

/// ts: a storage that refuses writes still switches the view for this session
#[test]
fn refused_writes_still_switch_view() {
    let (stub, mut store) = setup();
    stub.fail_writes.set(true);
    store.subscribe(|| {});
    store.set_view(SidebarView::Inbox);
    assert_eq!(store.read().view, SidebarView::Inbox);
    assert!(!stub.data.borrow().contains_key(SIDEBAR_PREFERENCES_KEY));
}

/// ts: a window's own copies of stored fields hear another window's write, and only that
#[test]
fn own_copies_hear_only_other_windows() {
    let (stub, mut store) = setup();
    let heard: Rc<RefCell<Vec<SidebarPreferences>>> = Rc::default();
    let sink = heard.clone();
    let id = store.subscribe_other_windows(move |prefs| sink.borrow_mut().push(prefs.clone()));
    store.write(
        &SidebarPreferencesPatch { project_order: Some(vec!["local:alpha".into()]), ..Default::default() },
        None,
    );
    assert!(heard.borrow().is_empty());

    let next = with(&stub.stored(), "projectOrder", aiden_json::json!(["studio:p", "local:alpha"]));
    let next = with(&next, "expandedWorkspaceIds", aiden_json::json!(["alpha"]));
    other_window_writes(&stub, &mut store, &next);
    {
        let heard = heard.borrow();
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].project_order, ["studio:p", "local:alpha"]);
        assert_eq!(heard[0].expanded_workspace_ids, ["alpha"]);
        assert_eq!(heard[0].chat_sort, SidebarChatSort::LastActivity);
    }

    store.on_storage_event(Some("aiden-agent.other"));
    store.unsubscribe(id);
    let next = with(&stub.stored(), "chatSort", Value::from("created"));
    other_window_writes(&stub, &mut store, &next);
    assert_eq!(heard.borrow().len(), 1);
}

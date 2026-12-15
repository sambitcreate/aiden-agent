//! port-of: renderer/main/bots/bot-delete-dialog.test.tsx

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_delete_dialog::{
    BotDeleteFlow, BotDeleteHost, BotDeleteTarget, bot_delete_description, bot_delete_dialog_view, bot_delete_title,
};
use aiden_feature_bots::bots_view::{BotDefinition, BotQueryCache, Completion, DEFAULT_BOT_AVATAR};
use aiden_feature_bots::sidebar_preferences::{
    BOT_SIDEBAR_PREFERENCES_KEY, BotSidebarPreferencesStore, SidebarPreferencesStorage, parse_bot_sidebar_preferences,
    serialize_bot_sidebar_preferences,
};
use aiden_rune_test::Harness;
use rune::{Cx, El};
use serde_json::json;

#[derive(Clone, Default)]
struct MemoryStorage {
    values: Rc<RefCell<BTreeMap<String, String>>>,
}

impl SidebarPreferencesStorage for MemoryStorage {
    fn get_item(&self, key: &str) -> Option<String> {
        self.values.borrow().get(key).cloned()
    }

    fn set_item(&self, key: &str, value: &str) -> Result<(), String> {
        self.values.borrow_mut().insert(key.to_owned(), value.to_owned());
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct IpcCall {
    channel: String,
    args: Vec<String>,
}

type DeleteHandler = Rc<dyn Fn(&str, Completion<Result<(), String>>)>;
type ListHandler = Rc<dyn Fn(Completion<Result<Vec<BotDefinition>, String>>)>;

#[derive(Clone)]
struct DeleteHost {
    calls: Rc<RefCell<Vec<IpcCall>>>,
    delete_handler: DeleteHandler,
    list_handler: ListHandler,
}

impl DeleteHost {
    fn new(delete_handler: DeleteHandler, list_handler: ListHandler) -> Self {
        Self { calls: Rc::new(RefCell::new(Vec::new())), delete_handler, list_handler }
    }
}

impl BotDeleteHost for DeleteHost {
    fn bots_delete(&mut self, bot_id: &str, done: Completion<Result<(), String>>) {
        self.calls.borrow_mut().push(IpcCall { channel: "bots:delete".to_owned(), args: vec![bot_id.to_owned()] });
        (self.delete_handler)(bot_id, done);
    }

    fn bots_list(&mut self, done: Completion<Result<Vec<BotDefinition>, String>>) {
        self.calls.borrow_mut().push(IpcCall { channel: "bots:list".to_owned(), args: Vec::new() });
        (self.list_handler)(done);
    }
}

fn storage_with(preferences: Option<String>) -> MemoryStorage {
    let storage = MemoryStorage::default();
    if let Some(raw) = preferences {
        storage.set_item(BOT_SIDEBAR_PREFERENCES_KEY, &raw).unwrap();
    }
    storage
}

fn store_for(storage: &MemoryStorage, now: i64) -> Rc<RefCell<BotSidebarPreferencesStore>> {
    Rc::new(RefCell::new(BotSidebarPreferencesStore::new(Rc::new(storage.clone()), Rc::new(move || now))))
}

fn make_flow(
    host: DeleteHost,
    target: BotDeleteTarget,
    storage: &MemoryStorage,
    cache: BotQueryCache,
    initial_path: &str,
) -> BotDeleteFlow<DeleteHost> {
    BotDeleteFlow::new(host, target, true, store_for(storage, 100), cache, initial_path)
}

fn view(flow: &BotDeleteFlow<DeleteHost>, _cx: &mut Cx<BotDeleteFlow<DeleteHost>>) -> El {
    let look = Look::fallback(false);
    bot_delete_dialog_view(flow, &look)
}

fn all_text<S: 'static>(h: &Harness<S>) -> String {
    let mut parts = Vec::new();
    for node in h.elements() {
        if let Some(text) = node.text {
            parts.push(text);
        }
        if let Some(label) = node.label {
            parts.push(label);
        }
    }
    parts.join(" ")
}

fn has_exact_text<S: 'static>(h: &Harness<S>, needle: &str) -> bool {
    h.elements().iter().any(|node| node.text.as_deref() == Some(needle) || node.label.as_deref() == Some(needle))
}

fn states<S: 'static>(h: &Harness<S>, role: &str, name: &str) -> Vec<String> {
    h.tree()
        .as_array()
        .and_then(|nodes| {
            nodes.iter().find(|node| {
                node.get("role").and_then(|r| r.as_str()) == Some(role)
                    && node.get("name").and_then(|r| r.as_str()) == Some(name)
            })
        })
        .and_then(|node| node.get("states"))
        .and_then(|states| states.as_array())
        .map(|states| states.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

fn disabled<S: 'static>(h: &Harness<S>, name: &str) -> bool {
    states(h, "button", name).iter().any(|state| state == "disabled")
}

fn ok_delete(_bot_id: &str, done: Completion<Result<(), String>>) {
    done.complete(Ok(()));
}

fn empty_list(done: Completion<Result<Vec<BotDefinition>, String>>) {
    done.complete(Ok(Vec::new()));
}

/// ts: the delete confirmation warns exactly what is erased
#[test]
fn the_delete_confirmation_warns_exactly_what_is_erased() {
    let storage = storage_with(None);
    let host = DeleteHost::new(Rc::new(ok_delete), Rc::new(empty_list));
    let flow = make_flow(host, BotDeleteTarget::new("bot-1", "Chief"), &storage, BotQueryCache::new(), "/bots/bot-1");
    let h = Harness::mount(flow, view, (800.0, 600.0), false);
    assert!(h.by_role("heading", &bot_delete_title("Chief")).is_some());
    assert!(has_exact_text(&h, &bot_delete_description("Chief")));
    assert_eq!(
        bot_delete_description("Chief"),
        "This permanently erases Chief's chat, memory, instructions, routines, files, and photo. This can't be undone."
    );
    assert!(h.by_role("button", "Delete Bot").is_some());
}

/// ts: confirming calls bots:delete and returns to the Bots list
#[test]
fn confirming_calls_bots_delete_and_returns_to_the_bots_list() {
    let storage = storage_with(None);
    let host = DeleteHost::new(Rc::new(ok_delete), Rc::new(empty_list));
    let calls = Rc::clone(&host.calls);
    let flow = make_flow(host, BotDeleteTarget::new("bot-1", "Chief"), &storage, BotQueryCache::new(), "/bots/bot-1");
    let mut h = Harness::mount(flow, view, (800.0, 600.0), false);
    let confirm = h.by_role("button", "Delete Bot").expect("Delete Bot button");
    h.click_node(&confirm);
    assert_eq!(h.state().pathname(), "/bots");
    let first = calls
        .borrow()
        .iter()
        .find(|call| call.channel.starts_with("bots:") && call.channel != "bots:getCanonicalPhoto")
        .cloned()
        .expect("a bots call");
    assert_eq!(first, IpcCall { channel: "bots:delete".to_owned(), args: vec!["bot-1".to_owned()] });
}

/// ts: a failed delete keeps the dialog open and the Bot in place
#[test]
fn a_failed_delete_keeps_the_dialog_open_and_the_bot_in_place() {
    let storage = storage_with(None);
    let host = DeleteHost::new(
        Rc::new(|_bot_id, done| {
            done.complete(Err("Error invoking remote method 'bots:delete': Error: This Bot is busy.".to_owned()));
        }),
        Rc::new(empty_list),
    );
    let flow = make_flow(host, BotDeleteTarget::new("bot-1", "Chief"), &storage, BotQueryCache::new(), "/bots/bot-1");
    let mut h = Harness::mount(flow, view, (800.0, 600.0), false);
    let confirm = h.by_role("button", "Delete Bot").expect("Delete Bot button");
    h.click_node(&confirm);
    assert!(!disabled(&h, "Delete Bot"));
    assert_eq!(h.state().pathname(), "/bots/bot-1");
    assert!(!h.all_by_role("alertdialog").is_empty());
    assert_eq!(h.state().toasts, vec!["This Bot is busy.".to_owned()]);
    assert!(all_text(&h).contains("Chief"));
}

/// ts: deleting the pinned Bot unpins it, even when it was the last Bot, and a failed delete keeps the pin
#[test]
fn deleting_the_pinned_bot_unpins_it_even_when_it_was_the_last_bot_and_a_failed_delete_keeps_the_pin() {
    let prefs = aiden_feature_bots::sidebar_preferences::BotSidebarPreferences {
        since: 1,
        pinned_bot_id: Some("bot-1".to_owned()),
        last_viewed: [("bot-1".to_owned(), 5)].into_iter().collect(),
        seen_reply_at: [("bot-1".to_owned(), 4)].into_iter().collect(),
    };
    let raw = serialize_bot_sidebar_preferences(&prefs);
    let storage = storage_with(Some(raw));
    let fail = Rc::new(Cell::new(true));
    let host = DeleteHost::new(
        Rc::new({
            let fail = Rc::clone(&fail);
            move |_bot_id, done| {
                if fail.get() {
                    done.complete(Err(
                        "Error invoking remote method 'bots:delete': Error: This Bot is busy.".to_owned()
                    ));
                } else {
                    done.complete(Ok(()));
                }
            }
        }),
        Rc::new(empty_list),
    );
    let flow = make_flow(host, BotDeleteTarget::new("bot-1", "Chief"), &storage, BotQueryCache::new(), "/bots/bot-1");
    let mut h = Harness::mount(flow, view, (800.0, 600.0), false);
    let stored = |storage: &MemoryStorage| {
        let raw = storage.get_item(BOT_SIDEBAR_PREFERENCES_KEY);
        parse_bot_sidebar_preferences(raw.as_deref(), 100)
    };
    let confirm = h.by_role("button", "Delete Bot").expect("Delete Bot button");
    h.click_node(&confirm);
    assert!(!disabled(&h, "Delete Bot"));
    assert_eq!(stored(&storage).pinned_bot_id.as_deref(), Some("bot-1"), "nothing was deleted");

    fail.set(false);
    let confirm = h.by_role("button", "Delete Bot").expect("Delete Bot button");
    h.click_node(&confirm);
    assert_eq!(h.state().pathname(), "/bots");
    let after = stored(&storage);
    assert_eq!(after.pinned_bot_id, None);
    assert_eq!(after.last_viewed.get("bot-1"), None);
    assert_eq!(after.seen_reply_at.get("bot-1"), None);
}

/// ts: deleting a Bot that is not on screen leaves the page, and any unsaved edits on it, where they are
#[test]
fn deleting_a_bot_that_is_not_on_screen_leaves_the_page_and_any_unsaved_edits_on_it_where_they_are() {
    let storage = storage_with(None);
    let host = DeleteHost::new(Rc::new(ok_delete), Rc::new(empty_list));
    let calls = Rc::clone(&host.calls);
    let flow = make_flow(
        host,
        BotDeleteTarget::new("bot-2", "Scout"),
        &storage,
        BotQueryCache::new(),
        "/bots/bot-1?page=instructions",
    );
    let mut h = Harness::mount(flow, view, (800.0, 600.0), false);
    assert!(!h.all_by_role("alertdialog").is_empty());
    let confirm = h.by_role("button", "Delete Bot").expect("Delete Bot button");
    h.click_node(&confirm);
    assert!(calls.borrow().iter().any(|call| call.channel == "bots:delete"));
    // The confirm handler has finished once the button is no longer busy.
    assert!(!disabled(&h, "Delete Bot"));
    assert_eq!(h.state().pathname(), "/bots/bot-1");
    assert_eq!(h.state().search_str(), "?page=instructions");
}

/// ts: a deleted Bot leaves the cached list at once, before the list is read again
#[test]
fn a_deleted_bot_leaves_the_cached_list_at_once_before_the_list_is_read_again() {
    let storage = storage_with(None);
    let pending_list = Rc::new(RefCell::new(None));
    let host = DeleteHost::new(
        Rc::new(ok_delete),
        Rc::new({
            let pending_list = Rc::clone(&pending_list);
            move |done| {
                *pending_list.borrow_mut() = Some(done);
            }
        }),
    );
    let cached_bot = |id: &str, name: &str| BotDefinition {
        id: id.to_owned(),
        revision: "rev-1".to_owned(),
        name: name.to_owned(),
        description: "Plans trips".to_owned(),
        instructions: "Plan trips.".to_owned(),
        avatar: DEFAULT_BOT_AVATAR,
        created_at: 1,
        updated_at: 1,
    };
    let mut cache = BotQueryCache::new();
    cache.set_bots_list(&["bots", "active"], vec![cached_bot("bot-1", "Chief"), cached_bot("bot-2", "Scout")], 10);
    cache.set_data(&["bot-open-work", "bot-1"], json!({ "note": "deleted Bot responsibility" }));
    cache.set_data(&["bot-routine-models", "bot-1", "routine-1"], json!({ "selection": "deleted Bot choice" }));
    cache.set_data(&["bot-open-work", "bot-2"], json!({ "note": "other Bot responsibility" }));

    let flow = make_flow(host, BotDeleteTarget::new("bot-1", "Chief"), &storage, cache, "/bots/bot-1");
    let mut h = Harness::mount(flow, view, (800.0, 600.0), false);
    let dialog = h.all_by_role("alertdialog").into_iter().next().expect("alertdialog");
    assert_eq!(dialog.name(), Some("Delete Chief?"));
    let confirm = h.by_role("button", "Delete Bot").expect("Delete Bot button");
    h.click_node(&confirm);
    assert_eq!(h.state().pathname(), "/bots");
    assert_eq!(h.state().cache.bots_list_ids(&["bots", "active"]), Some(vec!["bot-2".to_owned()]));
    assert_eq!(h.state().cache.get_data(&["bot-open-work", "bot-1"]), None);
    assert_eq!(h.state().cache.get_data(&["bot-routine-models", "bot-1", "routine-1"]), None);
    assert_eq!(
        h.state().cache.get_data(&["bot-open-work", "bot-2"]),
        Some(&json!({ "note": "other Bot responsibility" }))
    );
}

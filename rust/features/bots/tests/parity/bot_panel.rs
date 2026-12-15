//! port-of: renderer/main/bots/bot-panel.test.tsx

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::type_complexity,
    clippy::let_underscore_must_use,
    clippy::bool_assert_comparison,
    reason = "tests fail loudly"
)]

use std::cell::{Cell, RefCell};

use std::path::PathBuf;
use std::rc::Rc;

use aiden_feature_bots::bot_panel::{
    ActivityTabModel, BOT_PANEL_ID, BOT_PANEL_OPEN_KEY, BOT_PANEL_TAB_KEY, BOT_PANEL_WIDTH_BOUNDS, BotChatHeaderState,
    BotChatPaneState, BotDeleteHost, BotFilesHost, BotFilesState, BotLibraryFileKind, BotLibraryFilter, BotLiveEvent,
    BotLiveHost, BotLiveRuntime, BotLiveSnapshot, BotMemoryEdit, BotMemoryEntry, BotMemoryHost, BotMemoryTarget,
    BotMemoryView, BotPanelFileRequest, BotPanelScreen, BotPanelShowOptions, BotPanelStore, BotPanelTab,
    BotPanelWidthState, BotRoutine, BotRoutinesHost, BotToolPhase, BotTranscriptEntry, BotTranscriptToolCall,
    FilesReply, FocusElement, FocusSwap, LiveSubscribeReply, Load, MemoryEditInput, MemoryPanelStorage, MemoryRouter,
    PanelStorage, RoutedBotPanelProvider, RoutineEditorState, RoutineUpdateInput, RoutinesState, StopReason,
    ToolResultStatus, WorkspaceFileDocument, WorkspaceFileEntry, WorkspaceFileIndex, WorkspaceImageDocument,
    bot_activity_log, bot_chat_route_bot_id, bot_panel_view, bot_step_row_text, build_library_sections,
    classify_library_file, format_bot_activity_when, is_bot_panel_focus_key, should_restore_environment_focus,
};
use aiden_feature_bots::sidebar_preferences::{
    BOT_SIDEBAR_PREFERENCES_KEY, BotSidebarPreferencesStore, SidebarPreferencesStorage, parse_bot_sidebar_preferences,
};
use aiden_rune_test::Harness;
use rune::{Key, KeyEvent, Mods};

// Test-only aliases for production helpers whose names are exported by the module.
use aiden_feature_bots::bot_panel::{ActivityPanelState, library_visible_count};

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

fn new_storage() -> MemoryPanelStorage {
    MemoryPanelStorage::new()
}

fn panel_store(storage: &MemoryPanelStorage) -> BotPanelStore {
    let shared: Rc<dyn PanelStorage> = Rc::new(storage.clone());
    BotPanelStore::new(shared)
}

fn panel_state_text(panel: &BotPanelStore) -> String {
    let state = panel.state();
    let request = match &state.file_request {
        Some(req) => format!("{}:{}#{}", req.bot_id, req.path, req.key),
        None => "none".to_owned(),
    };
    format!("{} {} {}", if state.open { "open" } else { "closed" }, state.tab.as_str(), request)
}

struct BlockedStorage;

impl PanelStorage for BlockedStorage {
    fn get_item(&self, _key: &str) -> Result<Option<String>, String> {
        Err("storage is blocked".to_owned())
    }

    fn set_item(&self, _key: &str, _value: &str) -> Result<(), String> {
        Err("storage is blocked".to_owned())
    }
}

#[derive(Clone)]
struct LiveHostState {
    subscribe: Rc<RefCell<Box<dyn FnMut(&str) -> LiveSubscribeReply>>>,
    unsub: Rc<RefCell<Vec<String>>>,
}

struct TestLiveHost {
    state: Rc<LiveHostState>,
}

impl BotLiveHost for TestLiveHost {
    fn subscribe(&mut self, bot_id: &str) -> LiveSubscribeReply {
        (self.state.subscribe.borrow_mut())(bot_id)
    }

    fn unsubscribe(&mut self, bot_id: &str) {
        self.state.unsub.borrow_mut().push(bot_id.to_owned());
    }
}

fn live_runtime(mut subscribe: impl FnMut(&str) -> LiveSubscribeReply + 'static) -> BotLiveRuntime {
    let state = Rc::new(LiveHostState {
        subscribe: Rc::new(RefCell::new(Box::new(move |bot_id: &str| subscribe(bot_id)))),
        unsub: Rc::new(RefCell::new(Vec::new())),
    });
    BotLiveRuntime::new(Box::new(TestLiveHost { state }))
}

fn live_subscribe_calls(runtime: &BotLiveRuntime) -> usize {
    runtime.calls_with_channel("bots:live:subscribe")
}

fn live_unsubscribe_calls(runtime: &BotLiveRuntime) -> usize {
    runtime.calls_with_channel("bots:live:unsubscribe")
}

fn live_view_text(consumer: &aiden_feature_bots::bot_panel::LiveConsumer) -> String {
    let view = consumer.view();
    if let Some(snapshot) = view.snapshot {
        format!(
            "{} entries {} {}",
            snapshot.entries.len(),
            if view.stale { "stale" } else { "fresh" },
            if view.failed { "failed" } else { "ok" }
        )
    } else if view.failed {
        "failed".to_owned()
    } else {
        "loading".to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileCall {
    channel: String,
    args: Vec<String>,
}

impl FileCall {
    fn is(&self, channel: &str) -> bool {
        self.channel == channel
    }
}

type ListHandler = Box<dyn FnMut(&str) -> FilesReply<WorkspaceFileIndex>>;
type ReadHandler = Box<dyn FnMut(&str, &str) -> FilesReply<WorkspaceFileDocument>>;
type ImageHandler = Box<dyn FnMut(&str, &str) -> FilesReply<WorkspaceImageDocument>>;
type RevealHandler = Box<dyn FnMut(&str, &str) -> Result<String, String>>;

struct FilesHostState {
    list: Option<ListHandler>,
    read: Option<ReadHandler>,
    image: Option<ImageHandler>,
    reveal: Option<RevealHandler>,
    calls: Vec<FileCall>,
}

#[derive(Clone)]
struct TestFilesHost {
    state: Rc<RefCell<FilesHostState>>,
}

impl TestFilesHost {
    fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(FilesHostState {
                list: None,
                read: None,
                image: None,
                reveal: None,
                calls: Vec::new(),
            })),
        }
    }

    fn list(self, f: impl FnMut(&str) -> FilesReply<WorkspaceFileIndex> + 'static) -> Self {
        self.state.borrow_mut().list = Some(Box::new(f));
        self
    }

    fn read(self, f: impl FnMut(&str, &str) -> FilesReply<WorkspaceFileDocument> + 'static) -> Self {
        self.state.borrow_mut().read = Some(Box::new(f));
        self
    }

    fn image(self, f: impl FnMut(&str, &str) -> FilesReply<WorkspaceImageDocument> + 'static) -> Self {
        self.state.borrow_mut().image = Some(Box::new(f));
        self
    }

    fn reveal(self, f: impl FnMut(&str, &str) -> Result<String, String> + 'static) -> Self {
        self.state.borrow_mut().reveal = Some(Box::new(f));
        self
    }

    fn into_rc(self) -> Rc<RefCell<dyn BotFilesHost>> {
        Rc::new(RefCell::new(self))
    }

    fn count(&self, channel: &str) -> usize {
        self.state.borrow().calls.iter().filter(|call| call.is(channel)).count()
    }

    fn args_for(&self, channel: &str) -> Vec<Vec<String>> {
        self.state.borrow().calls.iter().filter(|call| call.is(channel)).map(|call| call.args.clone()).collect()
    }
}

impl BotFilesHost for TestFilesHost {
    fn files_list(&mut self, bot_id: &str) -> FilesReply<WorkspaceFileIndex> {
        let mut state = self.state.borrow_mut();
        state.calls.push(FileCall { channel: "bots:files:list".to_owned(), args: vec![bot_id.to_owned()] });
        match state.list.as_mut() {
            Some(handler) => handler(bot_id),
            None => FilesReply::Ready(Err("no list handler".to_owned())),
        }
    }

    fn files_read(&mut self, bot_id: &str, path: &str) -> FilesReply<WorkspaceFileDocument> {
        let mut state = self.state.borrow_mut();
        state
            .calls
            .push(FileCall { channel: "bots:files:read".to_owned(), args: vec![bot_id.to_owned(), path.to_owned()] });
        match state.read.as_mut() {
            Some(handler) => handler(bot_id, path),
            None => FilesReply::Ready(Err(format!("{path} is not a file."))),
        }
    }

    fn files_read_image(&mut self, bot_id: &str, path: &str) -> FilesReply<WorkspaceImageDocument> {
        let mut state = self.state.borrow_mut();
        state.calls.push(FileCall {
            channel: "bots:files:readImage".to_owned(),
            args: vec![bot_id.to_owned(), path.to_owned()],
        });
        match state.image.as_mut() {
            Some(handler) => handler(bot_id, path),
            None => FilesReply::Ready(Err(format!("{path} is not a supported image."))),
        }
    }

    fn files_reveal(&mut self, bot_id: &str, path: &str) -> Result<String, String> {
        let mut state = self.state.borrow_mut();
        state
            .calls
            .push(FileCall { channel: "bots:files:reveal".to_owned(), args: vec![bot_id.to_owned(), path.to_owned()] });
        match state.reveal.as_mut() {
            Some(handler) => handler(bot_id, path),
            None => Ok(path.to_owned()),
        }
    }
}

fn groceries_index() -> WorkspaceFileIndex {
    WorkspaceFileIndex {
        entries: vec![
            WorkspaceFileEntry::directory("lists", "lists", "", 0),
            WorkspaceFileEntry::in_dir("lists/groceries.md", "groceries.md", "lists", 1, Some(1.0)),
        ],
        truncated: false,
        skipped_directories: 0,
        root_path: None,
    }
}

fn groceries_doc(path: &str) -> WorkspaceFileDocument {
    WorkspaceFileDocument {
        path: path.to_owned(),
        content: "eggs\nmilk".to_owned(),
        size: Some(9.0),
        modified_at: Some(1.0),
        version: Some("v1".to_owned()),
    }
}

fn groceries_host() -> TestFilesHost {
    TestFilesHost::new()
        .list(|_| FilesReply::Ready(Ok(groceries_index())))
        .read(|_, path| FilesReply::Ready(Ok(groceries_doc(path))))
}

fn memory_view(entries: &[(&str, &str)]) -> BotMemoryView {
    let list =
        entries.iter().map(|(id, text)| BotMemoryEntry { id: (*id).to_owned(), text: (*text).to_owned() }).collect();
    BotMemoryView::new("bot-1", &format!("rev-{}", entries.len()), list, Vec::new())
}

struct TestMemoryHost {
    edits: Rc<RefCell<Vec<MemoryEditInput>>>,
    view: BotMemoryView,
}

impl BotMemoryHost for TestMemoryHost {
    fn memory_edit(&mut self, input: MemoryEditInput) -> Result<BotMemoryView, String> {
        self.edits.borrow_mut().push(input);
        Ok(self.view.clone())
    }
}

struct TestRoutinesHost {
    list: Vec<BotRoutine>,
    updates: Rc<RefCell<Vec<RoutineUpdateInput>>>,
    saved_enabled: bool,
}

impl BotRoutinesHost for TestRoutinesHost {
    fn routines_list(&mut self, _bot_id: &str) -> Result<Vec<BotRoutine>, String> {
        Ok(self.list.clone())
    }

    fn routines_update(&mut self, input: RoutineUpdateInput) -> Result<BotRoutine, String> {
        self.updates.borrow_mut().push(input.clone());
        let mut saved = self.list[0].clone();
        saved.enabled = self.saved_enabled;
        saved.updated_at = 11;
        Ok(saved)
    }
}

struct TestDeleteHost {
    calls: Rc<RefCell<Vec<String>>>,
}

impl BotDeleteHost for TestDeleteHost {
    fn delete_bot(&mut self, bot_id: &str) -> Result<(), String> {
        self.calls.borrow_mut().push(bot_id.to_owned());
        Ok(())
    }
}

#[derive(Clone)]
struct SidebarMemory(Rc<MemoryPanelStorage>);

impl SidebarPreferencesStorage for SidebarMemory {
    fn get_item(&self, key: &str) -> Option<String> {
        self.0.get(key)
    }

    fn set_item(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.set(key, value);
        Ok(())
    }
}

fn sidebar_store(storage: Rc<MemoryPanelStorage>) -> Rc<RefCell<BotSidebarPreferencesStore>> {
    let backend: Rc<dyn SidebarPreferencesStorage> = Rc::new(SidebarMemory(storage));
    let store = BotSidebarPreferencesStore::new(backend, Rc::new(|| 1000));
    Rc::new(RefCell::new(store))
}

fn live_snapshot(bot_id: &str, text: Option<&str>) -> BotLiveSnapshot {
    match text {
        Some(text) => BotLiveSnapshot::with_user_text(bot_id, text),
        None => BotLiveSnapshot::idle(bot_id),
    }
}

fn chat_snapshot(entries: Vec<BotTranscriptEntry>) -> BotLiveSnapshot {
    BotLiveSnapshot::with_entries("bot-1", entries)
}

fn document_title(replies: &[aiden_feature_bots::bot_panel::BotActivityReply], index: usize, now: i64) -> String {
    let reply = &replies[index];
    let title = if reply.routine { format!("{} (routine)", reply.title) } else { reply.title.clone() };
    format!("{} · {title}", format_bot_activity_when(reply.at, now))
}

fn step_texts(reply: &aiden_feature_bots::bot_panel::BotActivityReply) -> Vec<String> {
    reply.steps.iter().map(bot_step_row_text).collect()
}

fn node_marker<T: Clone + 'static, S: 'static>(h: &Harness<S>, key: &str) -> Option<T> {
    let node = h.by_key(key)?;
    let (x, y) = node.center();
    let picked = h.rt.element_at(x, y)?;
    picked.data::<T>().cloned()
}

fn panel_marker<S: 'static>(h: &Harness<S>) -> aiden_feature_bots::bot_panel::BotPanelStateMarker {
    node_marker(h, "bot-panel").expect("panel marker")
}

fn header_marker<S: 'static>(h: &Harness<S>) -> aiden_feature_bots::bot_panel::BotPanelHeaderMarker {
    node_marker(h, "bot-panel-header").expect("header marker")
}

fn a11y_node<S: 'static>(h: &Harness<S>, key: &str) -> Option<serde_json::Value> {
    let suffix = format!("/{key}");
    let mut stack = vec![h.a11y()];
    while let Some(node) = stack.pop() {
        if node.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&suffix)) {
            return Some(node);
        }
        if let Some(children) = node.get("children").and_then(serde_json::Value::as_array) {
            stack.extend(children.iter().cloned());
        }
    }
    None
}

fn has_state<S: 'static>(h: &Harness<S>, key: &str, state: &str) -> bool {
    a11y_node(h, key)
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .any(|s| s.as_str() == Some(state))
}

fn inside_panel_nodes<S: 'static>(h: &Harness<S>, panel_key: &str, role: &str) -> Vec<aiden_rune_test::Node> {
    let panel = h.by_key(panel_key).expect("panel keyed node");
    let prefix = format!("{}/", panel.info.path);
    h.all_by_role(role).into_iter().filter(|n| n.info.path.starts_with(&prefix)).collect()
}

fn press_key<S: 'static>(h: &mut Harness<S>, key: Key) {
    h.rt.key(KeyEvent { key, mods: Mods::default() });
    h.rt.frame(0.0);
}

fn temp_root(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("aiden-bot-panel-{name}-{}-{n}", std::process::id()));
    let _ignored = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("temp root");
    root
}

fn base64_decode(input: &str) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        if byte == b'=' {
            break;
        }
        let Some(index) = TABLE.iter().position(|c| *c == byte) else { continue };
        buffer = (buffer << 6) | index as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Panel persistence, context and routing
// ---------------------------------------------------------------------------------------------

/// ts: a file asked for twice is two requests, and the toggle closes and reopens on the same tab
#[test]
fn a_file_asked_for_twice_is_two_requests_and_the_toggle_closes_and_reopens_on_the_same_tab() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    assert_eq!(panel_state_text(&panel), "closed activity none");

    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-a", "lists/groceries.md"));
    let first = panel_state_text(&panel);
    assert!(first.starts_with("open files bot-a:lists/groceries.md#"), "{first}");
    let first_key = panel.file_request().unwrap().key;
    assert!(first.ends_with(&format!("#{first_key}")));

    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-a", "lists/groceries.md"));
    let second_key = panel.file_request().unwrap().key;
    assert_ne!(second_key, first_key, "the same chip clicked again selects its file again");

    panel.actions().toggle();
    assert!(panel_state_text(&panel).starts_with("closed files "), "{}", panel_state_text(&panel));
    panel.actions().toggle();
    assert!(panel_state_text(&panel).starts_with("open files "), "{}", panel_state_text(&panel));
}

/// ts: the Bot panel comes back open on its last tab after a relaunch, under its own keys only
#[test]
fn the_bot_panel_comes_back_open_on_its_last_tab_after_a_relaunch_under_its_own_keys_only() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    panel.actions().show(BotPanelTab::Memory, BotPanelShowOptions::default());
    drop(panel);

    let reopened = panel_store(&storage);
    assert_eq!(panel_state_text(&reopened), "open memory none");
    assert_eq!(storage.get(BOT_PANEL_OPEN_KEY).as_deref(), Some("true"));
    assert_eq!(storage.get(BOT_PANEL_TAB_KEY).as_deref(), Some("memory"));
    for key in [
        "aiden-agent.environment.open",
        "aiden-agent.environment.open-tabs-v1",
        "aiden-agent.environment.tab",
        "aiden-agent.quick-view.open",
    ] {
        assert_eq!(storage.get(key), None, "{key}");
    }
}

/// ts: a saved tab this build doesn't know, or a garbled open flag, opens closed on Activity
#[test]
fn a_saved_tab_this_build_doesnt_know_or_a_garbled_open_flag_opens_closed_on_activity() {
    let storage = new_storage();
    storage.set(BOT_PANEL_TAB_KEY, "sketchbook");
    storage.set(BOT_PANEL_OPEN_KEY, "yes");
    let panel = panel_store(&storage);
    assert_eq!(panel_state_text(&panel), "closed activity none");
}

/// ts: the panel persists under its literal keys, so a relaunch finds them
#[test]
fn the_panel_persists_under_its_literal_keys_so_a_relaunch_finds_them() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    panel.actions().show(BotPanelTab::Memory, BotPanelShowOptions::default());
    assert_eq!(storage.get("aiden-agent.bot-panel.open").as_deref(), Some("true"));
    assert_eq!(storage.get("aiden-agent.bot-panel.tab").as_deref(), Some("memory"));
}

/// ts: storage that throws leaves the panel closed on Activity, and it still works
#[test]
fn storage_that_throws_leaves_the_panel_closed_on_activity_and_it_still_works() {
    let storage: Rc<dyn PanelStorage> = Rc::new(BlockedStorage);
    let panel = BotPanelStore::new(storage);
    assert_eq!(panel_state_text(&panel), "closed activity none");
    panel.actions().show(BotPanelTab::Memory, BotPanelShowOptions::default());
    assert_eq!(panel_state_text(&panel), "open memory none");
}

/// ts: a path asked for without its Bot selects nothing, and the same path twice is two requests
#[test]
fn a_path_asked_for_without_its_bot_selects_nothing_and_the_same_path_twice_is_two_requests() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::unscoped_path("a.md"));
    assert_eq!(panel.file_request().map(|r| r.key), None, "an unscoped path selects nothing");
    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-a", "a.md"));
    let first = panel.file_request().map(|r| r.key);
    assert!(first.is_some());
    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-a", "a.md"));
    let second = panel.file_request().map(|r| r.key);
    assert!(second.is_some());
    assert_ne!(second, first);
}

/// ts: a file asked for in one Bot's chat is dropped when the chat moves to another Bot
#[test]
fn a_file_asked_for_in_one_bots_chat_is_dropped_when_the_chat_moves_to_another_bot() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    panel.set_routed_bot_id(Some("bot-a".to_owned()));
    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-a", "lists/groceries.md"));
    assert!(panel_state_text(&panel).starts_with("open files bot-a:lists/groceries.md#"));
    panel.set_routed_bot_id(Some("bot-b".to_owned()));
    assert_eq!(
        panel_state_text(&panel),
        "open files none",
        "the panel stays open on its tab; only the stale file request goes"
    );
}

/// ts: a page that is not a Bot chat keeps a file request, so it lands when that Bot's chat opens
#[test]
fn a_page_that_is_not_a_bot_chat_keeps_a_file_request_so_it_lands_when_that_bots_chat_opens() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    panel.set_routed_bot_id(Some("bot-b".to_owned()));
    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-a", "lists/groceries.md"));
    let request = panel_state_text(&panel);
    assert!(request.starts_with("open files bot-a:lists/groceries.md#"));
    panel.set_routed_bot_id(None);
    assert_eq!(panel_state_text(&panel), request, "a page that is no Bot's chat keeps it");
    panel.set_routed_bot_id(Some("bot-a".to_owned()));
    assert_eq!(panel_state_text(&panel), request, "B → nowhere → A keeps the request made for A");
    panel.set_routed_bot_id(None);
    panel.set_routed_bot_id(Some("bot-b".to_owned()));
    assert_eq!(panel_state_text(&panel), "open files none", "reaching a different Bot drops it");
}

/// ts: the routed provider follows the router: a request for one Bot is dropped on reaching another, and it stops listening when it unmounts
#[test]
fn the_routed_provider_follows_the_router_a_request_for_one_bot_is_dropped_on_reaching_another_and_it_stops_listening_when_it_unmounts()
 {
    let router = MemoryRouter::new("/bots/bot-a/chat");
    let storage = new_storage();
    let panel = panel_store(&storage);
    let provider = RoutedBotPanelProvider::mount(router.clone(), panel.clone());
    assert_eq!(provider.store.routed_bot_id().as_deref(), Some("bot-a"));
    provider.store.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-a", "lists/groceries.md"));
    assert!(panel_state_text(&provider.store).starts_with("open files bot-a:"));

    router.load();
    router.navigate("/bots");
    router.emit_on_resolved();
    assert!(panel_state_text(&provider.store).starts_with("open files bot-a:"), "the Bots home is not another Bot");

    router.navigate("/bots/bot-b/chat");
    router.emit_on_resolved();
    assert_eq!(panel_state_text(&provider.store), "open files none");
    assert_eq!(router.listener_count(), 1);
    drop(provider);
    assert_eq!(router.listener_count(), 0, "unmounting removes its router listener");
    router.emit_on_resolved();
    assert_eq!(bot_chat_route_bot_id("/bots/bot-b/chat").as_deref(), Some("bot-b"));
}

/// ts: a component that only acts keeps one stable set of actions while panel state changes
#[test]
fn a_component_that_only_acts_keeps_one_stable_set_of_actions_while_panel_state_changes() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let seen_before = panel.actions().clone();
    panel.actions().show(BotPanelTab::Memory, BotPanelShowOptions::default());
    panel.actions().toggle();
    let seen_after = panel.actions().clone();
    assert_eq!(seen_before, seen_after);
    assert_eq!(seen_before.stable_id(), seen_after.stable_id());
}

// ---------------------------------------------------------------------------------------------
// Shared live subscription store
// ---------------------------------------------------------------------------------------------

/// ts: a Bot's chat and its Activity tab share one live subscription, and closing the tab never stops the chat's
#[test]
fn a_bots_chat_and_its_activity_tab_share_one_live_subscription_and_closing_the_tab_never_stops_the_chats() {
    let runtime = live_runtime(|bot_id| LiveSubscribeReply::Ready(Ok(live_snapshot(bot_id, None))));
    let chat = runtime.use_live(Some("bot-1"));
    let activity = runtime.use_live(Some("bot-1"));
    assert_eq!(live_view_text(&activity), "0 entries fresh ok");
    drop(activity);
    runtime.emit_event(BotLiveEvent::entry("bot-1", "e1", 1, BotTranscriptEntry::user("u1", "Plan dinners")));
    assert_eq!(chat.view().snapshot.as_ref().unwrap().entries.len(), 1);
    assert_eq!(live_subscribe_calls(&runtime), 1);
    assert_eq!(live_unsubscribe_calls(&runtime), 0);
}

/// ts: independent consumers of one Bot still make a single subscribe, and the last one out closes it
#[test]
fn independent_consumers_of_one_bot_still_make_a_single_subscribe_and_the_last_one_out_closes_it() {
    let runtime = live_runtime(|bot_id| LiveSubscribeReply::Ready(Ok(live_snapshot(bot_id, None))));
    let one = runtime.use_live(Some("bot-1"));
    let two = runtime.use_live(Some("bot-1"));
    let three = runtime.use_live(Some("bot-1"));
    assert_eq!(live_view_text(&three), "0 entries fresh ok");
    assert_eq!(one.view().snapshot.as_ref().unwrap().entries.len(), 0);
    assert_eq!(two.view().snapshot.as_ref().unwrap().entries.len(), 0);
    drop(one);
    drop(three);
    runtime.flush_microtasks();
    assert_eq!(live_unsubscribe_calls(&runtime), 0, "one consumer is still watching");
    drop(two);
    runtime.flush_microtasks();
    assert_eq!(live_unsubscribe_calls(&runtime), 1);
    assert_eq!(live_subscribe_calls(&runtime), 1);
}

/// ts: switching Bots never shows the old Bot's conversation, even for an old event or a slow answer
#[test]
fn switching_bots_never_shows_the_old_bots_conversation_even_for_an_old_event_or_a_slow_answer() {
    let runtime = live_runtime(|bot_id| {
        if bot_id == "bot-1" {
            LiveSubscribeReply::Ready(Ok(live_snapshot("bot-1", Some("first Bot's message"))))
        } else {
            LiveSubscribeReply::Pending
        }
    });
    let mut switched = runtime.use_live(Some("bot-1"));
    let other = runtime.use_live(Some("bot-1"));
    assert_eq!(live_view_text(&switched), "1 entries fresh ok");
    let snap = switched.view().snapshot.unwrap();
    assert_eq!(format!("{}:{}", snap.bot_id, snap.entries[0].id()), "bot-1:bot-1-u0");

    switched.set_bot(Some("bot-2"));
    assert_eq!(switched.view().snapshot, None, "not the old Bot's view, not even for one render");
    runtime.emit_event(BotLiveEvent::entry("bot-1", "e1", 1, BotTranscriptEntry::user("late", "too late")));
    assert_eq!(switched.view().snapshot, None);

    let token = runtime.last_pending_token().expect("bot-2 subscribe pending");
    runtime.complete_pending(token, Ok(live_snapshot("bot-2", Some("second Bot's message"))));
    let snap = switched.view().snapshot.unwrap();
    assert_eq!(snap.bot_id, "bot-2");
    assert_eq!(snap.entries[0].id(), "bot-2-u0");
    assert_eq!(runtime.live_channel_calls(), ["bots:live:subscribe:bot-1", "bots:live:subscribe:bot-2"]);
    drop(other);
}

/// ts: a subscribe that failed is retried when a later consumer joins, instead of wedging it
#[test]
fn a_subscribe_that_failed_is_retried_when_a_later_consumer_joins_instead_of_wedging_it() {
    let attempts = Rc::new(Cell::new(0u32));
    let attempts_for_host = Rc::clone(&attempts);
    let runtime = live_runtime(move |bot_id| {
        attempts_for_host.set(attempts_for_host.get() + 1);
        if attempts_for_host.get() == 1 {
            LiveSubscribeReply::Ready(Err("main was busy".to_owned()))
        } else {
            LiveSubscribeReply::Ready(Ok(live_snapshot(bot_id, None)))
        }
    });
    let first = runtime.use_live(Some("bot-1"));
    assert_eq!(live_view_text(&first), "failed");
    let later = runtime.use_live(Some("bot-1"));
    assert!(later.view().snapshot.is_some() && !later.view().failed);
    assert!(first.view().snapshot.is_some() && !first.view().failed);
    assert_eq!(live_subscribe_calls(&runtime), 2);
    drop(first);
    drop(later);
    runtime.flush_microtasks();
    let after = runtime.use_live(Some("bot-1"));
    assert!(after.view().snapshot.is_some() && !after.view().failed);
}

/// ts: remounting a consumer in one commit, then a second root joining mid-subscribe, still leaves one open subscription
#[test]
fn remounting_a_consumer_in_one_commit_then_a_second_root_joining_mid_subscribe_still_leaves_one_open_subscription() {
    let runtime = live_runtime(|_| LiveSubscribeReply::Pending);
    let chat_before = runtime.use_live(Some("bot-1"));
    drop(chat_before);
    let chat = runtime.use_live(Some("bot-1"));
    let panel = runtime.use_live(Some("bot-1"));
    runtime.flush_microtasks();
    let token = runtime.last_pending_token().expect("one pending subscribe");
    runtime.complete_pending(token, Ok(live_snapshot("bot-1", None)));
    assert!(!panel.view().failed && panel.view().snapshot.is_some());
    assert!(!chat.view().failed && chat.view().snapshot.is_some());
    assert_eq!(live_subscribe_calls(&runtime), 1);
    let live_calls = runtime.live_channel_calls();
    assert_ne!(live_calls.last().map(String::as_str), Some("bots:live:unsubscribe:"), "main is still subscribed");
    assert_ne!(live_calls.last().map(String::as_str), Some("bots:live:unsubscribe:bot-1"));
    drop(panel);
    drop(chat);
    runtime.flush_microtasks();
    assert_eq!(live_unsubscribe_calls(&runtime), 1);
}

/// ts: a gap that cannot be re-subscribed keeps the last view, flagged as failed, once retries run out
#[test]
fn a_gap_that_cannot_be_resubscribed_keeps_the_last_view_flagged_as_failed_once_retries_run_out() {
    let calls = Rc::new(Cell::new(0u32));
    let calls_for_host = Rc::clone(&calls);
    let runtime = live_runtime(move |bot_id| {
        calls_for_host.set(calls_for_host.get() + 1);
        if calls_for_host.get() == 1 {
            LiveSubscribeReply::Ready(Ok(live_snapshot(bot_id, Some("still here"))))
        } else {
            LiveSubscribeReply::Ready(Err("main went away".to_owned()))
        }
    });
    let last = runtime.use_live(Some("bot-1"));
    assert_eq!(live_view_text(&last), "1 entries fresh ok");
    runtime.emit_event(BotLiveEvent::partial("bot-1", "e1", 9, "x"));
    assert_eq!(last.view().snapshot.as_ref().unwrap().entries.len(), 1);
    assert!(!last.view().failed);
    for delay in [500.0, 1000.0, 1500.0] {
        let view = last.view();
        assert_eq!(view.snapshot.as_ref().unwrap().entries.len(), 1);
        assert!(!view.failed, "still retrying");
        runtime.tick(delay);
        runtime.flush_microtasks();
    }
    let view = last.view();
    assert_eq!(view.snapshot.as_ref().unwrap().entries.len(), 1);
    assert!(view.failed);
}

/// ts: a consumer joining a store that failed after it had a view retries it
#[test]
fn a_consumer_joining_a_store_that_failed_after_it_had_a_view_retries_it() {
    let calls = Rc::new(Cell::new(0u32));
    let calls_for_host = Rc::clone(&calls);
    let runtime = live_runtime(move |bot_id| {
        calls_for_host.set(calls_for_host.get() + 1);
        let n = calls_for_host.get();
        if (2..=5).contains(&n) {
            LiveSubscribeReply::Ready(Err("main went away".to_owned()))
        } else {
            LiveSubscribeReply::Ready(Ok(live_snapshot(bot_id, Some(&format!("reply {n}")))))
        }
    });
    let chat = runtime.use_live(Some("bot-1"));
    assert!(chat.view().snapshot.is_some() && !chat.view().failed);
    runtime.emit_event(BotLiveEvent::partial("bot-1", "e1", 9, "x"));
    for delay in [500.0, 1000.0, 1500.0] {
        runtime.tick(delay);
        runtime.flush_microtasks();
    }
    assert!(chat.view().snapshot.is_some(), "failed, but its last view is kept");
    let panel = runtime.use_live(Some("bot-1"));
    runtime.flush_microtasks();
    assert_eq!(calls.get(), 6, "joining retried the subscription once");
    assert_eq!(live_subscribe_calls(&runtime), 6);
    assert!(panel.view().snapshot.is_some() && !panel.view().failed);
}

/// ts: a joining consumer's retry that fails too keeps the last view on screen, flagged as failed
#[test]
fn a_joining_consumers_retry_that_fails_too_keeps_the_last_view_on_screen_flagged_as_failed() {
    let calls = Rc::new(Cell::new(0u32));
    let calls_for_host = Rc::clone(&calls);
    let runtime = live_runtime(move |bot_id| {
        calls_for_host.set(calls_for_host.get() + 1);
        if calls_for_host.get() == 1 {
            LiveSubscribeReply::Ready(Ok(live_snapshot(bot_id, Some("still here"))))
        } else {
            LiveSubscribeReply::Ready(Err("main went away".to_owned()))
        }
    });
    let chat = runtime.use_live(Some("bot-1"));
    assert!(chat.view().snapshot.is_some());
    runtime.emit_event(BotLiveEvent::partial("bot-1", "e1", 9, "x"));
    for delay in [500.0, 1000.0, 1500.0] {
        runtime.tick(delay);
        runtime.flush_microtasks();
    }
    let view = chat.view();
    assert_eq!(view.snapshot.as_ref().unwrap().entries.len(), 1);
    assert!(view.failed);
    assert_eq!(calls.get(), 5, "the first view, the gap's re-subscribe and three retries");
    let panel = runtime.use_live(Some("bot-1"));
    let panel_view = panel.view();
    assert_eq!(panel_view.snapshot.as_ref().unwrap().entries.len(), 1);
    assert!(panel_view.failed, "the joiner sees the kept view while it retries");
    runtime.flush_microtasks();
    assert_eq!(calls.get(), 6, "joining retried the subscription once");
    let chat_view = chat.view();
    assert_eq!(chat_view.snapshot.as_ref().unwrap().entries.len(), 1, "the retry failed, and the view is still there");
    assert!(chat_view.failed);
    let panel_view = panel.view();
    assert_eq!(panel_view.snapshot.as_ref().unwrap().entries.len(), 1);
    assert!(panel_view.failed);
}

// ---------------------------------------------------------------------------------------------
// Rune panel view: toggle, tabs, focus, Escape, header, Home/End, Activity scroller
// ---------------------------------------------------------------------------------------------

fn view_screen() -> BotPanelScreen {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let shared: Rc<dyn PanelStorage> = Rc::new(storage);
    BotPanelScreen::new(panel, "bot-1", "Planner", shared)
}

/// ts: the panel toggle opens the Bot panel with the hero and primary tabs, focused on the selected tab, and Close gives focus back
#[test]
fn the_panel_toggle_opens_the_bot_panel_with_the_hero_and_primary_tabs_focused_on_the_selected_tab_and_close_gives_focus_back()
 {
    let mut h = Harness::mount(view_screen(), bot_panel_view, (900.0, 700.0), false);
    assert_eq!(panel_marker(&h).open, false);
    let toggle = h.by_role("button", "Show panel").expect("Show panel");
    h.focus(toggle.key());
    h.click_node(&toggle);
    h.settle();
    assert_eq!(panel_marker(&h).open, true);
    let panel = h.by_role("complementary", "Bot panel").expect("Bot panel");
    assert_eq!(panel.info.key.as_deref(), Some("bot-panel"));
    assert!(inside_panel_nodes(&h, "bot-panel", "button").iter().any(|n| n.name() == Some("Change Planner’s look")));
    assert!(inside_panel_nodes(&h, "bot-panel", "button").iter().any(|n| n.name() == Some("Rename Planner")));
    let tabs: Vec<String> =
        inside_panel_nodes(&h, "bot-panel", "tab").iter().map(|n| n.name().unwrap_or_default().to_owned()).collect();
    assert_eq!(tabs, ["Activity", "Library", "Settings"]);
    let labels: Vec<String> = h.all_by_role("button").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert!(!labels.iter().any(|label| label.starts_with("Close ") && label.ends_with(" tab")));
    assert!(!labels.iter().any(|label| label == "New workspace tab"));
    assert!(!labels.iter().any(|label| label == "Open tabs"));
    assert_eq!(h.focused().as_deref(), Some("bot-panel-activity-tab"));
    assert!(!should_restore_environment_focus(Some(&FocusElement::new("bot-panel-activity-tab")), "tools"));
    press_key(&mut h, Key::Right);
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("bot-panel-files-tab"));
    assert!(has_state(&h, "bot-panel-files-tab", "selected"));
    assert!(has_state(&h, "bot-panel-toggle", "checked"), "Hide panel is pressed");
    let close = h.by_key("bot-panel-close").expect("close");
    h.click_node(&close);
    h.settle();
    assert_eq!(panel_marker(&h).open, false);
    assert_eq!(h.focused().as_deref(), Some("bot-panel-toggle"));
}

/// ts: a panel restored open at launch does not take focus
#[test]
fn a_panel_restored_open_at_launch_does_not_take_focus() {
    let storage = new_storage();
    storage.set("aiden-agent.bot-panel.open", "true");
    let panel = panel_store(&storage);
    let shared: Rc<dyn PanelStorage> = Rc::new(storage);
    let screen = BotPanelScreen::new(panel, "bot-1", "Planner", shared);
    let mut h = Harness::mount(screen, bot_panel_view, (900.0, 700.0), false);
    assert_eq!(panel_marker(&h).open, true);
    assert!(h.by_label("No activity yet").is_some());
    h.advance(16.0);
    assert!(!h.state().panel.focus_inside_panel());
    assert_ne!(h.focused().as_deref(), Some("bot-panel-activity-tab"));
}

/// ts: Escape inside the Bot panel closes it and leaves the workspace panel's saved state alone
#[test]
fn escape_inside_the_bot_panel_closes_it_and_leaves_the_workspace_panels_saved_state_alone() {
    let storage = new_storage();
    storage.set("aiden-agent.environment.open", "true");
    storage.set("aiden-agent.environment.open-tabs-v1", "[\"files\"]");
    let panel = panel_store(&storage);
    let shared: Rc<dyn PanelStorage> = Rc::new(storage.clone());
    let screen = BotPanelScreen::new(panel, "bot-1", "Planner", shared);
    let mut h = Harness::mount(screen, bot_panel_view, (900.0, 700.0), false);
    h.click("bot-panel-toggle");
    h.settle();
    assert_eq!(panel_marker(&h).open, true);
    h.update(|s, _| s.select_tab(BotPanelTab::Files));
    h.settle();
    h.focus("bot-panel-files-tab");
    assert_eq!(h.focused().as_deref(), Some("bot-panel-files-tab"));
    assert!(has_state(&h, "bot-panel-files-tab", "selected"));
    press_key(&mut h, Key::Escape);
    h.settle();
    assert_eq!(panel_marker(&h).open, false);
    assert_eq!(storage.get("aiden-agent.environment.open").as_deref(), Some("true"));
    assert_eq!(storage.get("aiden-agent.environment.open-tabs-v1").as_deref(), Some("[\"files\"]"));
    h.click("bot-panel-toggle");
    h.settle();
    assert_eq!(panel_marker(&h).tab, "files", "it reopens where it was");
    assert!(has_state(&h, "bot-panel-files-tab", "selected"));
}

/// ts: Activity lists every step newest reply first, names a routine run, and tells failed from blocked
#[test]
fn activity_lists_every_step_newest_reply_first_names_a_routine_run_and_tells_failed_from_blocked() {
    let day_ms = 86_400_000_i64;
    let today = 20_000 * day_ms + 12 * 3_600_000;
    let yesterday = today - day_ms;
    let entries = vec![
        BotTranscriptEntry::routine("r1", "Sunday plan", "Plan next week", yesterday),
        BotTranscriptEntry::assistant(
            "a1",
            "",
            vec![
                BotTranscriptToolCall::new("c1", "read_file", BotToolPhase::Reading, "Read 1 file").detail("pantry.md"),
            ],
            StopReason::ToolUse,
            Some(yesterday),
        ),
        BotTranscriptEntry::tool_result("t1", "c1", "read_file", false, ToolResultStatus::Ok),
        BotTranscriptEntry::assistant("a2", "Planned.", Vec::new(), StopReason::Stop, Some(yesterday)),
        BotTranscriptEntry::User {
            id: "u1".to_owned(),
            text: "Plan dinners for this week".to_owned(),
            image_count: 0,
            at: Some(today),
        },
        BotTranscriptEntry::assistant(
            "a3",
            "",
            vec![
                BotTranscriptToolCall::new("c2", "web_search", BotToolPhase::Searching, "Searched the web")
                    .detail("dairy-free dinners"),
                BotTranscriptToolCall::new("c3", "run_command", BotToolPhase::Command, "Ran a command"),
                BotTranscriptToolCall::new("c4", "edit_file", BotToolPhase::Editing, "Edited 1 file")
                    .detail("meal-plan.md"),
            ],
            StopReason::ToolUse,
            Some(today),
        ),
        BotTranscriptEntry::tool_result("t2", "c2", "web_search", false, ToolResultStatus::Ok),
        BotTranscriptEntry::tool_result("t3", "c3", "run_command", true, ToolResultStatus::Failed),
        BotTranscriptEntry::tool_result("t4", "c4", "edit_file", true, ToolResultStatus::Blocked),
        BotTranscriptEntry::assistant("a4", "Here's your week.", Vec::new(), StopReason::Stop, Some(today)),
    ];
    let replies = bot_activity_log(&entries, false);
    let headings: Vec<String> = (0..replies.len()).map(|i| document_title(&replies, i, today)).collect();
    assert_eq!(headings.len(), 2);
    assert!(
        headings[0].starts_with("Today, ") && headings[0].ends_with(" · Plan dinners for this week"),
        "{}",
        headings[0]
    );
    assert!(
        headings[1].starts_with("Yesterday, ") && headings[1].ends_with(" · Sunday plan (routine)"),
        "{}",
        headings[1]
    );
    let steps: Vec<String> = replies.iter().flat_map(step_texts).collect();
    assert_eq!(
        steps,
        [
            "Searched the web · dairy-free dinners",
            "Couldn’t run a command",
            "Blocked: edit a file · meal-plan.md",
            "Read 1 file · pantry.md",
        ]
    );
    // The chat and Activity share one subscription.
    let runtime = live_runtime(move |_| LiveSubscribeReply::Ready(Ok(chat_snapshot(entries.clone()))));
    let chat = runtime.use_live(Some("bot-1"));
    let activity = runtime.use_live(Some("bot-1"));
    assert_eq!(live_subscribe_calls(&runtime), 1);
    assert!(chat.view().snapshot.is_some());
    assert!(activity.view().snapshot.is_some());
}

/// ts: Activity shows every step even when the chat keeps its activity quiet
#[test]
fn activity_shows_every_step_even_when_the_chat_keeps_its_activity_quiet() {
    let entries = vec![
        BotTranscriptEntry::User { id: "u1".to_owned(), text: "Go".to_owned(), image_count: 0, at: Some(1000) },
        BotTranscriptEntry::assistant(
            "a1",
            "",
            vec![BotTranscriptToolCall::new("c1", "read_file", BotToolPhase::Reading, "Read 1 file")],
            StopReason::ToolUse,
            None,
        ),
        BotTranscriptEntry::tool_result("t1", "c1", "read_file", false, ToolResultStatus::Ok),
        BotTranscriptEntry::assistant("a2", "Done.", Vec::new(), StopReason::Stop, None),
    ];
    let replies = bot_activity_log(&entries, false);
    let steps: Vec<String> = replies.iter().flat_map(step_texts).collect();
    assert_eq!(steps, ["Read 1 file"]);
}

/// ts: Library lists the Bot's files and opens a file read-only, with All files to go back, keeping focus in the panel
#[test]
fn library_lists_the_bots_files_and_opens_a_file_read_only_with_all_files_to_go_back_keeping_focus_in_the_panel() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let host = groceries_host();
    let host_rc = host.clone().into_rc();
    let shared: Rc<dyn PanelStorage> = Rc::new(storage);
    let mut screen = BotPanelScreen::new(panel, "bot-1", "Planner", shared);
    screen.files = BotFilesState::new("bot-1", "Planner", false, host_rc);
    screen.panel.actions().toggle();
    screen.select_tab(BotPanelTab::Files);
    let sections = screen.files.sections(Some(1_000.0));
    assert!(sections.iter().any(|s| s.items.iter().any(|i| i.entry.path == "lists/groceries.md")));
    screen.files.open_file("lists/groceries.md");
    assert_eq!(screen.files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    assert_eq!(host.args_for("bots:files:read"), vec![vec!["bot-1".to_owned(), "lists/groceries.md".to_owned()]]);
    assert_eq!(screen.files.focus_after_swap_taken(), Some(FocusSwap::Heading));
    screen.files.show_all_files();
    assert!(screen.files.path.is_none());
    assert_eq!(screen.files.focus_after_swap_taken(), Some(FocusSwap::Row("lists/groceries.md".to_owned())));
    assert!(screen.files.all_entries().iter().any(|e| e.path == "lists/groceries.md"));
    // Focus never fell out of the panel, so Escape still closes it.
    screen.panel.set_focused(Some("bot-panel-files-tab"));
    assert!(screen.panel.focus_inside_panel());
    screen.close_panel();
    assert!(!screen.panel.is_open());
}

/// ts: Files opens a requested file only for its own Bot, once, and not again after a remount
#[test]
fn files_opens_a_requested_file_only_for_its_own_bot_once_and_not_again_after_a_remount() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let host = groceries_host();
    let host_rc = host.clone().into_rc();
    let mut files = BotFilesState::new("bot-1", "Planner", true, host_rc);
    files.mount(None);
    assert!(matches!(files.index, Load::Ready { .. }));
    assert!(files.path.is_none());

    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-2", "lists/groceries.md"));
    let other_request: BotPanelFileRequest = panel.file_request().unwrap();
    files.apply_request(Some(&other_request));
    assert!(files.path.is_none(), "another Bot's request is not this Bot's file");
    assert_eq!(host.count("bots:files:read"), 0);

    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-1", "lists/groceries.md"));
    let request: BotPanelFileRequest = panel.file_request().unwrap();
    files.apply_request(Some(&request));
    assert_eq!(files.path.as_deref(), Some("lists/groceries.md"));
    assert_eq!(files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    files.show_all_files();
    assert!(files.path.is_none());

    // Remount with the same (handled) request: it does not reopen.
    let mut remounted = BotFilesState::new("bot-1", "Planner", true, host.clone().into_rc());
    remounted.mount(Some(&request));
    assert!(remounted.path.is_none(), "a remount does not reopen an old request");
    assert_eq!(host.count("bots:files:read"), 1);

    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-1", "lists/groceries.md"));
    let fresh: BotPanelFileRequest = panel.file_request().unwrap();
    remounted.apply_request(Some(&fresh));
    assert_eq!(remounted.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    assert_eq!(host.count("bots:files:read"), 2, "the same chip again is a new request");
}

/// ts: a file the Bot wrote is a chip that opens the panel's Library tab on that file, again after going back
#[test]
fn a_file_the_bot_wrote_is_a_chip_that_opens_the_panels_library_tab_on_that_file_again_after_going_back() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let host = groceries_host();
    let shared: Rc<dyn PanelStorage> = Rc::new(storage);
    let mut screen = BotPanelScreen::new(panel, "bot-1", "Planner", shared);
    screen.files = BotFilesState::new("bot-1", "Planner", false, host.clone().into_rc());
    assert_eq!(BotTranscriptEntry::file_chip_label("lists/groceries.md"), "Open groceries.md");

    screen.open_file_chip("lists/groceries.md");
    assert!(screen.panel.is_open());
    assert_eq!(screen.panel.tab(), BotPanelTab::Files);
    assert_eq!(screen.files.path.as_deref(), Some("lists/groceries.md"));
    assert_eq!(screen.files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    screen.files.show_all_files();
    assert!(screen.files.path.is_none());
    screen.open_file_chip("lists/groceries.md");
    assert_eq!(screen.files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    assert_eq!(host.count("bots:files:read"), 2, "the same chip selects its file again");
    assert!(screen.memory.editing.is_none(), "no Files dialog any more");
}

/// ts: the Bot's name opens the panel on its settings, and Pin to top in ••• pins the Bot
#[test]
fn the_bots_name_opens_the_panel_on_its_settings_and_pin_to_top_in_pins_the_bot() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let prefs_storage = Rc::new(new_storage());
    let prefs = sidebar_store(prefs_storage.clone());
    let mut header = BotChatHeaderState::new("bot-1", "Planner", panel.clone(), prefs);
    assert_eq!(BOT_PANEL_ID, "bot-panel");
    let focus_target = header.click_name();
    assert_eq!(focus_target, "bot-panel-advanced-tab");
    assert!(panel.is_open());
    assert_eq!(panel.tab(), BotPanelTab::Advanced);
    header.open_more_menu();
    assert!(header.menu_items().contains(&"Pin to top"));
    header.choose_menu_item("Pin to top");
    let raw = prefs_storage.get(BOT_SIDEBAR_PREFERENCES_KEY);
    assert_eq!(parse_bot_sidebar_preferences(raw.as_deref(), 0).pinned_bot_id.as_deref(), Some("bot-1"));
    header.open_more_menu();
    assert!(header.menu_items().contains(&"Unpin"));
}

/// ts: Delete Bot in the chat's ••• menu asks first and deletes nothing until confirmed
#[test]
fn delete_bot_in_the_chats_menu_asks_first_and_deletes_nothing_until_confirmed() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let prefs_storage = Rc::new(new_storage());
    let prefs = sidebar_store(prefs_storage);
    let mut header = BotChatHeaderState::new("bot-1", "Planner", panel, prefs);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let mut host = TestDeleteHost { calls: Rc::clone(&calls) };
    header.open_more_menu();
    header.choose_menu_item("Delete Bot");
    assert!(header.delete_dialog_open);
    assert_eq!(header.delete_dialog_title(), "Delete Planner?");
    assert!(!calls.borrow().iter().any(|c| c == "bot-1"), "nothing is deleted before confirming");
    assert!(header.confirm_delete(&mut host));
    assert_eq!(calls.borrow().as_slice(), ["bot-1"]);
}

/// ts: Memory in the panel opens from Activity and edits an entry
#[test]
fn memory_in_the_panel_opens_from_activity_and_edits_an_entry() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let shared: Rc<dyn PanelStorage> = Rc::new(storage.clone());
    let mut screen = BotPanelScreen::new(panel, "bot-1", "Planner", shared);
    screen.panel.actions().toggle();
    screen.open_memory_from_activity();
    assert_eq!(screen.panel.tab(), BotPanelTab::Memory);
    assert_eq!(screen.focus_key().as_deref(), Some("bot-panel-back"));
    let view = memory_view(&[("u-short", "Prefers short answers.")]);
    screen.memory.load(view);
    assert_eq!(screen.memory.view.as_ref().unwrap().user.entries[0].text, "Prefers short answers.");
    screen.memory.open_options("u-short");
    assert!(screen.memory.choose_edit());
    assert_eq!(screen.memory.editing.as_ref().unwrap().draft.text, "Prefers short answers.");
    screen.memory.set_edit_text("Prefers short, friendly answers.");
    let edits = Rc::new(RefCell::new(Vec::new()));
    let mut host = TestMemoryHost {
        edits: Rc::clone(&edits),
        view: memory_view(&[("u-short", "Prefers short, friendly answers.")]),
    };
    assert!(screen.memory.save_edit(&mut host));
    assert_eq!(
        screen.memory.edits,
        [MemoryEditInput {
            bot_id: "bot-1".to_owned(),
            edit: BotMemoryEdit::Replace {
                target: BotMemoryTarget::User,
                entry_id: "u-short".to_owned(),
                text: "Prefers short, friendly answers.".to_owned(),
            },
        }]
    );
    assert_eq!(edits.borrow().len(), 1);
    assert_eq!(screen.memory.view.as_ref().unwrap().user.entries[0].text, "Prefers short, friendly answers.");
}

/// ts: Activity shows the Bot's routines with inline enable toggles and Add routine
#[test]
fn activity_shows_the_bots_routines_with_inline_enable_toggles_and_add_routine() {
    let storage = new_storage();
    let storage_rc: Rc<dyn PanelStorage> = Rc::new(storage);
    let mut routines = RoutinesState::new("bot-1", storage_rc);
    let sample = BotRoutine::sample("task-1", "bot-1", "Weekly meal prep", "Every Sunday at 8:41 AM", 10);
    let updates = Rc::new(RefCell::new(Vec::new()));
    let mut host = TestRoutinesHost { list: vec![sample.clone()], updates: Rc::clone(&updates), saved_enabled: false };
    routines.load(&mut host);
    assert_eq!(routines.routines.len(), 1);
    assert_eq!(routines.routines[0].label, "Every Sunday at 8:41 AM");
    assert!(routines.routines[0].enabled, "switch starts checked");
    assert!(routines.toggle_enabled("task-1", false, &mut host));
    assert_eq!(updates.borrow().len(), 1);
    assert_eq!(
        updates.borrow()[0],
        RoutineUpdateInput {
            bot_id: "bot-1".to_owned(),
            id: "task-1".to_owned(),
            expected_updated_at: 10,
            enabled: false,
        }
    );
    routines.open_add_routine();
    assert!(matches!(routines.editor, RoutineEditorState::New));
}

/// ts: Activity offers Suggested Create a routine when empty and Hide dismisses it while keeping focus in panel
#[test]
fn activity_offers_suggested_create_a_routine_when_empty_and_hide_dismisses_it_while_keeping_focus_in_panel() {
    let storage = new_storage();
    let storage_rc: Rc<dyn PanelStorage> = Rc::new(storage.clone());
    let mut routines = RoutinesState::new("bot-1", storage_rc);
    assert!(routines.show_suggested());
    routines.open_suggested();
    assert!(matches!(routines.editor, RoutineEditorState::Suggestion));
    assert_eq!(routines.editor_title(), Some("Add routine"));
    routines.cancel_editor();
    assert!(matches!(routines.editor, RoutineEditorState::Closed));
    routines.hide_suggested();
    assert!(!routines.show_suggested());
    assert!(is_bot_panel_focus_key(&routines.focus_target), "focus stays in the panel");
    assert_eq!(storage.get("aiden-agent.bot-panel.suggested-hidden.bot-1").as_deref(), Some("true"));
    // Persisted across a remount of the Activity view.
    let mut reopened = RoutinesState::new("bot-1", Rc::new(storage));
    assert!(!reopened.show_suggested());
    reopened.open_suggested();
    assert!(matches!(reopened.editor, RoutineEditorState::Suggestion));
}

/// ts: BotPanelHeader keeps one persistent <header> node across Hero and Sub-view transitions
#[test]
fn bot_panel_header_keeps_one_persistent_header_node_across_hero_and_subview_transitions() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    panel.actions().toggle();
    let shared: Rc<dyn PanelStorage> = Rc::new(storage);
    let screen = BotPanelScreen::new(panel, "bot-1", "Planner", shared);
    let mut h = Harness::mount(screen, bot_panel_view, (900.0, 700.0), false);
    let header_before = h.by_key("bot-panel-header").expect("header");
    assert_eq!(header_before.info.key.as_deref(), Some("bot-panel-header"));
    assert_eq!(header_marker(&h).0, "hero");
    h.click("bot-panel-open-memory");
    h.settle();
    assert_eq!(header_marker(&h).0, "subview");
    let header_after = h.by_key("bot-panel-header").expect("header still mounted");
    assert_eq!(header_after.info.path, header_before.info.path, "the persistent header node stays");
}

/// ts: clicking Search library while viewing an open file returns directly to search in one click
#[test]
fn clicking_search_library_while_viewing_an_open_file_returns_directly_to_search_in_one_click() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let host = TestFilesHost::new()
        .list(|_| {
            FilesReply::Ready(Ok(WorkspaceFileIndex {
                entries: vec![WorkspaceFileEntry::in_dir("notes/plan.md", "plan.md", "notes", 1, Some(1_000.0))],
                truncated: false,
                skipped_directories: 0,
                root_path: Some("/bot".to_owned()),
            }))
        })
        .read(|_, path| {
            FilesReply::Ready(Ok(WorkspaceFileDocument {
                path: path.to_owned(),
                content: "Ship it".to_owned(),
                size: Some(7.0),
                modified_at: None,
                version: None,
            }))
        });
    let host_rc = host.clone().into_rc();
    let shared: Rc<dyn PanelStorage> = Rc::new(storage);
    let mut screen = BotPanelScreen::new(panel, "bot-1", "Planner", shared);
    screen.files = BotFilesState::new("bot-1", "Planner", false, host_rc);
    screen.panel.actions().toggle();
    screen.select_tab(BotPanelTab::Files);
    screen.handle_toggle_library_search();
    screen.files.set_query("plan");
    screen.files.sync_search(screen.tabs.library_search_open, screen.tabs.library_search_request);
    screen.files.open_file("notes/plan.md");
    screen.tabs.on_file_open_change(true);
    assert_eq!(screen.files.viewer.as_ref().and_then(|v| v.text_content()), Some("Ship it"));
    assert!(!screen.tabs.search_pressed(), "search button reads not pressed while a file is open");

    // One click on Search library returns directly to the search box with the query preserved.
    screen.handle_toggle_library_search();
    assert!(screen.tabs.library_search_open);
    assert_eq!(screen.tabs.library_search_request, 1);
    screen.files.sync_search(screen.tabs.library_search_open, screen.tabs.library_search_request);
    assert!(screen.files.path.is_none(), "returns from the open file to the list");
    assert_eq!(screen.files.query, "plan", "the query is preserved");
    assert!(screen.tabs.search_pressed());
    assert_eq!(screen.files.focus_target.as_deref(), Some("library-searchbox"));
}

/// ts: buildLibrarySections handles NaN modifiedAt and NFD macOS filenames cleanly
#[test]
fn build_library_sections_handles_nan_modified_at_and_nfd_macos_filenames_cleanly() {
    let day_ms = 86_400_000.0;
    let now = 20_000.0 * day_ms + 12.0 * 3_600_000.0;
    let entries = vec![
        WorkspaceFileEntry::file("a.md", "a.md", Some(f64::NAN)),
        WorkspaceFileEntry::file("Cafe\u{0301}.md", "Cafe\u{0301}.md", Some(now - 1000.0)),
        WorkspaceFileEntry::file("b.md", "b.md", Some(now - 2000.0)),
    ];
    let sections = build_library_sections(&entries, BotLibraryFilter::All, "", Some(now));
    let shape: Vec<(String, Vec<String>)> = sections
        .iter()
        .map(|section| {
            (
                section.id.label().to_lowercase().replace(' ', "_"),
                section.items.iter().map(|item| item.entry.path.clone()).collect(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            ("today".to_owned(), vec!["Cafe\u{0301}.md".to_owned(), "b.md".to_owned()]),
            ("older".to_owned(), vec!["a.md".to_owned()]),
        ]
    );
    let matched = build_library_sections(
        &[WorkspaceFileEntry::file("Cafe\u{0301}.md", "Cafe\u{0301}.md", Some(now - 1000.0))],
        BotLibraryFilter::All,
        "cafe",
        Some(now),
    );
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].items[0].display_name, "Café.md");
    assert_eq!(matched[0].items[0].ranges, vec![std::ops::Range { start: 0usize, end: 4 }]);
}

/// ts: Home and End in the tab strip jump to the first and last tab, and focus follows
#[test]
fn home_and_end_in_the_tab_strip_jump_to_the_first_and_last_tab_and_focus_follows() {
    let mut h = Harness::mount(view_screen(), bot_panel_view, (900.0, 700.0), false);
    h.click("bot-panel-toggle");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("bot-panel-activity-tab"));
    press_key(&mut h, Key::End);
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("bot-panel-advanced-tab"));
    assert!(has_state(&h, "bot-panel-advanced-tab", "selected"));
    press_key(&mut h, Key::Home);
    h.settle();
    assert_eq!(h.focused().as_deref(), Some("bot-panel-activity-tab"));
    assert!(has_state(&h, "bot-panel-activity-tab", "selected"));
}

/// ts: resizing the Bot panel saves its width under its own key and leaves the workspace width alone
#[test]
fn resizing_the_bot_panel_saves_its_width_under_its_own_key_and_leaves_the_workspace_width_alone() {
    let storage = new_storage();
    storage.set("aiden-agent.environment.width", "512");
    let shared: Rc<dyn PanelStorage> = Rc::new(storage.clone());
    let mut width = BotPanelWidthState::new(shared, BOT_PANEL_WIDTH_BOUNDS);
    assert!(width.handle_separator_key(Key::End));
    let saved = storage.get("aiden-agent.bot-panel.width");
    assert!(saved.as_deref().is_some_and(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())));
    assert_eq!(storage.get("aiden-agent.environment.width").as_deref(), Some("512"));
    assert_eq!(width.preferred_width, BOT_PANEL_WIDTH_BOUNDS.max);
}

/// ts: Activity says when the conversation couldn't be read, and Try again reads it
#[test]
fn activity_says_when_the_conversation_couldnt_be_read_and_try_again_reads_it() {
    let failing = Rc::new(Cell::new(true));
    let failing_for_host = Rc::clone(&failing);
    let runtime = live_runtime(move |_bot_id| {
        if failing_for_host.get() {
            LiveSubscribeReply::Ready(Err("main was busy".to_owned()))
        } else {
            LiveSubscribeReply::Ready(Ok(chat_snapshot(vec![
                BotTranscriptEntry::User { id: "u1".to_owned(), text: "Go".to_owned(), image_count: 0, at: Some(1) },
                BotTranscriptEntry::assistant(
                    "a1",
                    "",
                    vec![BotTranscriptToolCall::new("c1", "read_file", BotToolPhase::Reading, "Read 1 file")],
                    StopReason::ToolUse,
                    None,
                ),
                BotTranscriptEntry::tool_result("t1", "c1", "read_file", false, ToolResultStatus::Ok),
            ])))
        }
    });
    let mut activity = ActivityTabModel::mount_live(&runtime, Some("bot-1"), "Planner", true);
    let failed_text = ActivityPanelState::new("Planner").failed_message;
    assert_eq!(failed_text, "Aiden couldn’t load Planner’s activity.");
    assert!(activity.failed());
    assert!(activity.replies(1).is_empty(), "a failure is not an empty log");
    failing.set(false);
    activity.retry();
    let replies = activity.replies(1);
    let steps: Vec<String> = replies.iter().flat_map(step_texts).collect();
    assert_eq!(steps, ["Read 1 file"]);
}

/// ts: the Activity log's scroller can be reached by keyboard, inside a tab panel named once
#[test]
fn the_activity_logs_scroller_can_be_reached_by_keyboard_inside_a_tab_panel_named_once() {
    let mut h = Harness::mount(view_screen(), bot_panel_view, (900.0, 700.0), false);
    h.click("bot-panel-toggle");
    h.settle();
    let tab_panels = inside_panel_nodes(&h, "bot-panel", "tabpanel");
    assert_eq!(tab_panels.len(), 1);
    assert_eq!(tab_panels[0].name(), Some("Activity"));
    let scroller = h.by_key("bot-panel-activity-scroller").expect("scroller");
    assert!(scroller.info.focusable, "the scroller takes a tab stop");
    h.focus("bot-panel-activity-scroller");
    assert_eq!(h.focused().as_deref(), Some("bot-panel-activity-scroller"));
    assert!(
        !inside_panel_nodes(&h, "bot-panel", "region").iter().any(|n| n.name() == Some("Activity")),
        "no second landmark repeats the name"
    );
}

/// ts: coming back to Library keeps the list and the open file on screen while they are read again
#[test]
fn coming_back_to_library_keeps_the_list_and_the_open_file_on_screen_while_they_are_read_again() {
    let list_calls = Rc::new(Cell::new(0u32));
    let read_calls = Rc::new(Cell::new(0u32));
    let list_calls_host = Rc::clone(&list_calls);
    let read_calls_host = Rc::clone(&read_calls);
    let host = TestFilesHost::new()
        .list(move |_| {
            list_calls_host.set(list_calls_host.get() + 1);
            if list_calls_host.get() == 1 { FilesReply::Ready(Ok(groceries_index())) } else { FilesReply::Pending }
        })
        .read(move |_, path| {
            read_calls_host.set(read_calls_host.get() + 1);
            if read_calls_host.get() == 1 { FilesReply::Ready(Ok(groceries_doc(path))) } else { FilesReply::Pending }
        });
    let mut files = BotFilesState::new("bot-1", "Planner", true, host.clone().into_rc());
    files.mount(None);
    assert!(matches!(files.index, Load::Ready { .. }));
    files.set_active(false);
    files.set_active(true);
    assert_eq!(list_calls.get(), 2);
    assert!(matches!(files.index, Load::Ready { .. }), "the list stays while it is read again");
    assert!(!matches!(files.index, Load::Loading));
    let list_token = files.pending_list_token().expect("pending list");
    assert!(files.resolve_list(list_token, Ok(groceries_index())));

    files.open_file("lists/groceries.md");
    assert_eq!(files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    files.set_active(false);
    files.set_active(true);
    assert_eq!(read_calls.get(), 2);
    assert_eq!(files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    assert!(!matches!(files.viewer, Some(aiden_feature_bots::bot_panel::FileViewerState::Loading)));
    let read_token = files.pending_read_token().expect("pending read");
    assert!(files.resolve_read(
        read_token,
        Ok(WorkspaceFileDocument {
            path: "lists/groceries.md".to_owned(),
            content: "eggs\nmilk\nbread".to_owned(),
            size: Some(15.0),
            modified_at: Some(2.0),
            version: Some("v2".to_owned()),
        })
    ));
    assert_eq!(files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk\nbread"));
}

/// ts: a list that fails to refresh stays on screen with the failure above it, and Try again reads only the list
#[test]
fn a_list_that_fails_to_refresh_stays_on_screen_with_the_failure_above_it_and_try_again_reads_only_the_list() {
    let list_calls = Rc::new(Cell::new(0u32));
    let list_calls_host = Rc::clone(&list_calls);
    let host = TestFilesHost::new()
        .list(move |_| {
            list_calls_host.set(list_calls_host.get() + 1);
            if list_calls_host.get() == 2 {
                FilesReply::Ready(Err("disk went away".to_owned()))
            } else {
                FilesReply::Ready(Ok(groceries_index()))
            }
        })
        .read(|_, path| FilesReply::Ready(Ok(groceries_doc(path))));
    let host_handle = host.clone();
    let mut files = BotFilesState::new("bot-1", "Planner", true, host.into_rc());
    files.mount(None);
    assert!(matches!(files.index, Load::Ready { .. }));
    files.set_active(false);
    files.set_active(true);
    match &files.index {
        Load::Ready { value, refresh_error } => {
            assert_eq!(refresh_error.as_deref(), Some("disk went away"));
            assert!(!value.entries.is_empty());
        }
        other => panic!("expected ready with refresh error, got {other:?}"),
    }
    assert!(files.all_entries().iter().any(|e| e.path == "lists/groceries.md"));
    files.retry_list();
    assert_eq!(list_calls.get(), 3);
    assert!(matches!(&files.index, Load::Ready { refresh_error: None, .. }));
    assert_eq!(host_handle.count("bots:files:read"), 0, "Try again read nothing else");
}

/// ts: a Bot's turn ending re-reads the open Library list, so a file it just wrote shows without Refresh
#[test]
fn a_bots_turn_ending_rereads_the_open_library_list_so_a_file_it_just_wrote_shows_without_refresh() {
    let written = Rc::new(Cell::new(false));
    let written_host = Rc::clone(&written);
    let host = TestFilesHost::new().list(move |_| {
        let mut index = groceries_index();
        if written_host.get() {
            index.entries.push(WorkspaceFileEntry::in_dir("lists/todo.md", "todo.md", "lists", 1, Some(2.0)));
        }
        FilesReply::Ready(Ok(index))
    });
    let mut files = BotFilesState::new("bot-1", "Planner", true, host.into_rc());
    files.mount(None);
    assert!(!files.sections(Some(1_000.0)).iter().any(|s| s.items.iter().any(|i| i.entry.name == "todo.md")));
    written.set(true);
    files.on_bot_changed("bot-1", true);
    assert!(files.sections(Some(1_000.0)).iter().any(|s| s.items.iter().any(|i| i.entry.name == "todo.md")));
}

/// ts: a chip whose file can't be read shows why, Try again reads only that file, and All files still works
#[test]
fn a_chip_whose_file_cant_be_read_shows_why_try_again_reads_only_that_file_and_all_files_still_works() {
    let list_calls = Rc::new(Cell::new(0u32));
    let read_calls = Rc::new(Cell::new(0u32));
    let list_calls_host = Rc::clone(&list_calls);
    let read_calls_host = Rc::clone(&read_calls);
    let host = TestFilesHost::new()
        .list(move |_| {
            list_calls_host.set(list_calls_host.get() + 1);
            FilesReply::Ready(Ok(groceries_index()))
        })
        .read(move |_, path| {
            read_calls_host.set(read_calls_host.get() + 1);
            if read_calls_host.get() == 1 {
                FilesReply::Ready(Err("permission denied".to_owned()))
            } else {
                FilesReply::Ready(Ok(groceries_doc(path)))
            }
        });
    let storage = new_storage();
    let panel = panel_store(&storage);
    panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path("bot-1", "lists/groceries.md"));
    let request = panel.file_request();
    let mut files = BotFilesState::new("bot-1", "Planner", true, host.into_rc());
    files.mount(request.as_ref());
    match &files.viewer {
        Some(aiden_feature_bots::bot_panel::FileViewerState::Failed { message }) => {
            assert_eq!(message, "permission denied");
        }
        other => panic!("expected failed viewer, got {other:?}"),
    }
    assert_eq!(list_calls.get(), 1);
    files.retry_document();
    assert_eq!(files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
    assert_eq!(read_calls.get(), 2);
    assert_eq!(list_calls.get(), 1, "the list was not read again");
    files.show_all_files();
    assert!(matches!(files.index, Load::Ready { .. }));
}

/// ts: a chip clicked while the panel is open on Memory switches it to Library on that file
#[test]
fn a_chip_clicked_while_the_panel_is_open_on_memory_switches_it_to_library_on_that_file() {
    let storage = new_storage();
    let panel = panel_store(&storage);
    let host = groceries_host();
    let shared: Rc<dyn PanelStorage> = Rc::new(storage);
    let mut screen = BotPanelScreen::new(panel, "bot-1", "Planner", shared);
    screen.files = BotFilesState::new("bot-1", "Planner", false, host.into_rc());
    screen.panel.actions().toggle();
    screen.open_memory_from_activity();
    assert_eq!(screen.panel.tab(), BotPanelTab::Memory);
    assert_eq!(screen.focus_key().as_deref(), Some("bot-panel-back"), "entering a sub-view focuses Back");
    screen.open_file_chip("lists/groceries.md");
    assert_eq!(screen.panel.tab(), BotPanelTab::Files);
    assert_eq!(screen.files.viewer.as_ref().and_then(|v| v.text_content()), Some("eggs\nmilk"));
}

/// ts: a live event re-renders the Activity tab and leaves the Library tab alone
#[test]
fn a_live_event_rerenders_the_activity_tab_and_leaves_the_library_tab_alone() {
    let runtime = live_runtime(|_| LiveSubscribeReply::Ready(Ok(chat_snapshot(Vec::new()))));
    let mut activity = ActivityTabModel::mount_live(&runtime, Some("bot-1"), "Planner", true);
    // Library is not a live consumer: only the Activity consumer subscribes.
    assert_eq!(live_subscribe_calls(&runtime), 1);
    let activity_before = activity.render_count;
    for seq in 1..=3 {
        runtime.emit_event(BotLiveEvent::entry(
            "bot-1",
            "e1",
            seq,
            BotTranscriptEntry::user(&format!("u{seq}"), &format!("Message {seq}")),
        ));
        activity.refresh();
    }
    assert!(activity.render_count >= activity_before + 3, "the probe sees Activity re-render");
    // Library holds no live subscription, so no live event redrew it.
    let live_channels = runtime.live_channel_calls();
    assert_eq!(live_channels, ["bots:live:subscribe:bot-1"], "Library did not subscribe");
}

/// ts: Library filters by All/Media/Files, searches, and folds long groups behind Show more
#[test]
fn library_filters_by_all_media_files_searches_and_folds_long_groups_behind_show_more() {
    let day = 86_400_000.0;
    let now = 20_000.0 * day + 15.0 * 3_600_000.0;
    let entries = vec![
        WorkspaceFileEntry::in_dir("media/shot-1.png", "shot-1.png", "media", 1, Some(now - 1000.0)),
        WorkspaceFileEntry::file("claims.csv", "claims.csv", Some(now - 30.0 * day)),
        WorkspaceFileEntry::file("roadster.zip", "roadster.zip", Some(now - 31.0 * day)),
        WorkspaceFileEntry::file("notes-1.md", "notes-1.md", Some(now - 32.0 * day)),
        WorkspaceFileEntry::file("notes-2.md", "notes-2.md", Some(now - 33.0 * day)),
        WorkspaceFileEntry::file("notes-3.md", "notes-3.md", Some(now - 34.0 * day)),
        WorkspaceFileEntry::file("notes-4.md", "notes-4.md", Some(now - 35.0 * day)),
    ];
    assert_eq!(classify_library_file("shot-1.png"), BotLibraryFileKind::Media);
    assert_eq!(classify_library_file("claims.csv"), BotLibraryFileKind::Spreadsheet);
    assert_eq!(classify_library_file("roadster.zip"), BotLibraryFileKind::Archive);
    let media = build_library_sections(&entries, BotLibraryFilter::Media, "", Some(now));
    let media_shape: Vec<(&str, Vec<String>)> =
        media.iter().map(|s| (s.label, s.items.iter().map(|i| i.entry.name.clone()).collect())).collect();
    assert_eq!(media_shape, [("Today", vec!["shot-1.png".to_owned()])]);
    let file_sections = build_library_sections(&entries, BotLibraryFilter::Files, "", Some(now));
    assert_eq!(file_sections.iter().map(|s| s.label).collect::<Vec<_>>(), ["Older"]);
    assert_eq!(file_sections[0].items.len(), 6);

    let host = TestFilesHost::new().list({
        let entries = entries.clone();
        move |_| {
            FilesReply::Ready(Ok(WorkspaceFileIndex {
                entries: entries.clone(),
                truncated: false,
                skipped_directories: 0,
                root_path: None,
            }))
        }
    });
    let mut files = BotFilesState::new("bot-1", "Planner", true, host.into_rc());
    files.mount(None);
    let sections = files.sections(Some(now));
    let older = sections.iter().find(|s| s.id.label() == "Older").expect("Older");
    let visible = library_visible_count(older.items.len(), files.expanded_buckets.contains(&older.id), false);
    assert_eq!(visible, 5);
    assert!(!older.items.iter().take(visible).any(|i| i.entry.name == "notes-4.md"), "sixth older file starts folded");
    files.toggle_bucket(older.id);
    let visible = library_visible_count(older.items.len(), files.expanded_buckets.contains(&older.id), false);
    assert!(older.items.iter().take(visible).any(|i| i.entry.name == "notes-4.md"));

    files.set_filter(BotLibraryFilter::Media);
    let media_sections = files.sections(Some(now));
    assert!(media_sections.iter().any(|s| s.items.iter().any(|i| i.entry.name == "shot-1.png")));
    assert!(!media_sections.iter().any(|s| s.items.iter().any(|i| i.entry.name == "claims.csv")));

    files.set_filter(BotLibraryFilter::All);
    files.set_query("roadster");
    let searched = files.sections(Some(now));
    assert!(searched.iter().any(|s| s.items.iter().any(|i| i.entry.name == "roadster.zip")));
    assert!(!searched.iter().any(|s| s.items.iter().any(|i| i.entry.name == "claims.csv")));

    // Search box Escape clears the query without closing the panel; a second closes search and returns focus.
    files.set_search_open(true);
    files.set_query("roadster");
    let storage = new_storage();
    let mut panel = panel_store(&storage);
    panel.actions().toggle();
    assert!(files.on_search_escape());
    assert_eq!(files.query, "", "first Escape clears query");
    assert!(files.search_open);
    assert!(panel.is_open());
    assert!(files.on_search_escape());
    assert!(!files.search_open);
    assert_eq!(files.focus_target.as_deref(), Some("library-search-button"));
    // Focus returned to Search so Escape closes the panel.
    panel.set_focused(Some("bot-panel-files-tab"));
    assert!(panel.focus_inside_panel());
    panel.actions().close();
    assert!(!panel.is_open());
}

/// ts: Library search ranks prefix and word-start matches ahead of scattered-letter matches within a bucket
#[test]
fn library_search_ranks_prefix_and_word_start_matches_ahead_of_scattered_letter_matches_within_a_bucket() {
    let day = 86_400_000.0;
    let now = 20_000.0 * day + 15.0 * 3_600_000.0;
    let entries = vec![
        WorkspaceFileEntry::file("p_l_a_n_draft.md", "p_l_a_n_draft.md", Some(now - 1000.0)),
        WorkspaceFileEntry::file("myplan.md", "myplan.md", Some(now - 2000.0)),
        WorkspaceFileEntry::file("weekly-plan.md", "weekly-plan.md", Some(now - 3000.0)),
        WorkspaceFileEntry::file("plan.md", "plan.md", Some(now - 4000.0)),
    ];
    let sections = build_library_sections(&entries, BotLibraryFilter::All, "plan", Some(now));
    let shape: Vec<(&str, Vec<String>)> =
        sections.iter().map(|s| (s.label, s.items.iter().map(|i| i.entry.name.clone()).collect())).collect();
    assert_eq!(
        shape,
        [(
            "Today",
            vec![
                "plan.md".to_owned(),
                "weekly-plan.md".to_owned(),
                "myplan.md".to_owned(),
                "p_l_a_n_draft.md".to_owned(),
            ]
        )]
    );
}

/// ts: Library previews real binary PNGs via readImage and opens binary videos, archives, and unknown binary files without text-read errors
#[test]
fn library_previews_real_binary_pngs_via_read_image_and_opens_binary_videos_archives_and_unknown_binary_files_without_text_read_errors()
 {
    let root = temp_root("media");
    let png_bytes = base64_decode(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
    );
    let mp4_bytes: Vec<u8> = vec![0x00, 0x00, 0x00, 0x18, 0x66, 0x74, 0x79, 0x70, 0x69, 0x73, 0x6f, 0x6d, 0x00, 0xff];
    let zip_bytes: Vec<u8> = vec![0x50, 0x4b, 0x03, 0x04, 0x14, 0x00, 0xff, 0x00, 0x08, 0x00];
    let raw_binary_bytes: Vec<u8> = vec![0x00, 0xfe, 0xff, 0x01, 0x02, 0x00];
    std::fs::create_dir_all(root.join("media")).unwrap();
    std::fs::create_dir_all(root.join("archives")).unwrap();
    std::fs::write(root.join("media/shot-1.png"), &png_bytes).unwrap();
    std::fs::write(root.join("media/clip.mp4"), &mp4_bytes).unwrap();
    std::fs::write(root.join("archives/roadster.zip"), &zip_bytes).unwrap();
    std::fs::write(root.join("dump.dat"), &raw_binary_bytes).unwrap();

    let entries = vec![
        WorkspaceFileEntry::in_dir("media/shot-1.png", "shot-1.png", "media", 1, Some(1000.0)),
        WorkspaceFileEntry::in_dir("media/clip.mp4", "clip.mp4", "media", 1, Some(900.0)),
        WorkspaceFileEntry::in_dir("archives/roadster.zip", "roadster.zip", "archives", 1, Some(800.0)),
        WorkspaceFileEntry::file("dump.dat", "dump.dat", Some(700.0)),
    ];
    let root_for_list = root.clone();
    let root_for_read = root.clone();
    let root_for_image = root.clone();
    let root_for_reveal = root.clone();
    let revealed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let revealed_host = Rc::clone(&revealed);
    let host = TestFilesHost::new()
        .list(move |_| {
            FilesReply::Ready(Ok(WorkspaceFileIndex {
                entries: entries.clone(),
                truncated: false,
                skipped_directories: 0,
                root_path: Some(root_for_list.to_string_lossy().to_string()),
            }))
        })
        .read(move |_, path| {
            let bytes = std::fs::read(root_for_read.join(path)).unwrap_or_default();
            if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
                let name = path.rsplit('/').next().unwrap_or(path);
                return FilesReply::Ready(Err(format!("{name} is binary and cannot be edited as text.")));
            }
            FilesReply::Ready(Ok(WorkspaceFileDocument {
                path: path.to_owned(),
                content: String::from_utf8_lossy(&bytes).to_string(),
                size: Some(bytes.len() as f64),
                modified_at: Some(1.0),
                version: None,
            }))
        })
        .image(move |_, path| {
            let bytes = std::fs::read(root_for_image.join(path)).unwrap_or_default();
            FilesReply::Ready(Ok(WorkspaceImageDocument {
                path: path.to_owned(),
                mime_type: "image/png".to_owned(),
                size: bytes.len() as f64,
                data: bytes,
                modified_at: 1.0,
            }))
        })
        .reveal(move |_, path| {
            let resolved = std::fs::canonicalize(root_for_reveal.join(path)).map_err(|e| e.to_string())?;
            let text = resolved.to_string_lossy().to_string();
            revealed_host.borrow_mut().push(text.clone());
            Ok(text)
        });
    let host_handle = host.clone();
    let mut files = BotFilesState::new("bot-1", "Planner", true, host.into_rc());
    files.mount(None);
    files.set_filter(BotLibraryFilter::Media);
    files.open_file("media/shot-1.png");
    let preview = files.viewer.as_ref().and_then(|v| v.image_preview()).expect("PNG preview");
    assert_eq!(preview.url, "blob:bot-image-1");
    let created = files.urls.borrow().created.clone();
    assert_eq!(created[0].mime_type, "image/png");
    assert_eq!(created[0].size, png_bytes.len());
    assert_eq!(host_handle.count("bots:files:read"), 0, "PNG never calls text reader");
    assert_eq!(
        host_handle.args_for("bots:files:readImage"),
        vec![vec!["bot-1".to_owned(), "media/shot-1.png".to_owned()]]
    );
    files.reveal("media/shot-1.png");
    assert_eq!(revealed.borrow().len(), 1);
    assert_eq!(revealed.borrow()[0], std::fs::canonicalize(root.join("media/shot-1.png")).unwrap().to_string_lossy());

    // Returning to All files revokes the object URL.
    files.show_all_files();
    assert_eq!(files.urls.borrow().revoked, ["blob:bot-image-1"]);

    // Media filter: open a real binary MP4 — never invokes bots:files:read or readImage, offers reveal.
    files.set_filter(BotLibraryFilter::Media);
    files.open_file("media/clip.mp4");
    assert_eq!(
        files.viewer.as_ref().and_then(|v| v.unavailable_message()),
        Some("Video preview isn’t available here.")
    );
    assert!(
        matches!(files.viewer, Some(aiden_feature_bots::bot_panel::FileViewerState::Unavailable { .. })),
        "no Try again"
    );
    assert_eq!(host_handle.count("bots:files:read"), 0, "MP4 never calls text reader");
    assert_eq!(host_handle.count("bots:files:readImage"), 1, "MP4 never calls image reader");
    files.reveal("media/clip.mp4");
    assert_eq!(revealed.borrow().len(), 2);
    assert_eq!(revealed.borrow()[1], std::fs::canonicalize(root.join("media/clip.mp4")).unwrap().to_string_lossy());

    // Files filter: open a real binary ZIP archive — never invokes bots:files:read, offers reveal.
    files.show_all_files();
    files.set_filter(BotLibraryFilter::Files);
    files.open_file("archives/roadster.zip");
    assert_eq!(
        files.viewer.as_ref().and_then(|v| v.unavailable_message()),
        Some("Archive preview isn’t available here.")
    );
    assert_eq!(host_handle.count("bots:files:read"), 0, "ZIP never calls text reader");
    files.reveal("archives/roadster.zip");
    assert_eq!(revealed.borrow().len(), 3);
    assert_eq!(
        revealed.borrow()[2],
        std::fs::canonicalize(root.join("archives/roadster.zip")).unwrap().to_string_lossy()
    );

    // Unknown-extension binary file: real text reader rejects binary bytes, UI shows honest non-retryable fallback.
    files.show_all_files();
    files.set_filter(BotLibraryFilter::All);
    files.open_file("dump.dat");
    assert_eq!(
        files.viewer.as_ref().and_then(|v| v.unavailable_message()),
        Some("Preview isn’t available for binary files.")
    );
    assert!(
        matches!(files.viewer, Some(aiden_feature_bots::bot_panel::FileViewerState::Unavailable { .. })),
        "no Try again"
    );
    files.reveal("dump.dat");
    assert_eq!(revealed.borrow().len(), 4);
    assert_eq!(revealed.borrow()[3], std::fs::canonicalize(root.join("dump.dat")).unwrap().to_string_lossy());
    let _ignored = std::fs::remove_dir_all(&root);
}

/// ts: a streamed token leaves a mounted Activity log alone; a new step redraws it
#[test]
fn a_streamed_token_leaves_a_mounted_activity_log_alone_a_new_step_redraws_it() {
    let runtime = live_runtime(|_| LiveSubscribeReply::Ready(Ok(chat_snapshot(Vec::new()))));
    let mut activity = ActivityTabModel::mount_live(&runtime, Some("bot-1"), "Planner", true);
    assert!(activity.replies(1).is_empty(), "No activity yet");
    let before = activity.render_count;
    for seq in 1..=3 {
        runtime.emit_event(BotLiveEvent::partial("bot-1", "e1", seq as u64, &"Here".repeat(seq)));
        activity.refresh();
    }
    assert_eq!(activity.render_count, before, "tokens don't redraw the log");
    runtime.emit_event(BotLiveEvent::entry("bot-1", "e1", 4, BotTranscriptEntry::user("u1", "Plan dinners")));
    activity.refresh();
    assert!(activity.render_count > before, "an entry does");
}

/// ts: another Bot's pin or visit leaves the open chat alone; its own pin redraws it
#[test]
fn another_bots_pin_or_visit_leaves_the_open_chat_alone_its_own_pin_redraws_it() {
    let storage = Rc::new(new_storage());
    let prefs = sidebar_store(storage);
    let mut chat = BotChatPaneState::new(Rc::clone(&prefs), "bot-1");
    let before = chat.render_count;
    prefs.borrow_mut().toggle_pin("bot-9");
    chat.flush();
    prefs.borrow_mut().mark_viewed("bot-9", Some(5));
    chat.flush();
    assert_eq!(chat.render_count, before, "the transcript is not redrawn for another Bot");
    prefs.borrow_mut().toggle_pin("bot-1");
    chat.flush();
    assert!(chat.render_count > before, "its own pin is shown in its menu");
}

/// ts: coming back to a Bot shows its last view at once, marked stale, until the fresh snapshot lands
#[test]
fn coming_back_to_a_bot_shows_its_last_view_at_once_marked_stale_until_the_fresh_snapshot_lands() {
    let opens = Rc::new(Cell::new(0u32));
    let opens_host = Rc::clone(&opens);
    let runtime = live_runtime(move |bot_id| {
        opens_host.set(opens_host.get() + 1);
        if opens_host.get() == 1 {
            LiveSubscribeReply::Ready(Ok(live_snapshot(bot_id, Some("Welcome back"))))
        } else {
            LiveSubscribeReply::Pending
        }
    });
    let first = runtime.use_live(Some("bot-1"));
    assert_eq!(live_view_text(&first), "1 entries fresh ok");
    drop(first);
    runtime.flush_microtasks();
    let reopened = runtime.use_live(Some("bot-1"));
    assert_eq!(live_view_text(&reopened), "1 entries stale ok", "the remembered view shows on the first render");
    assert_eq!(opens.get(), 2);
    let token = runtime.last_pending_token().expect("fresh subscribe pending");
    let mut snapshot = live_snapshot("bot-1", Some("Welcome back"));
    snapshot.entries.push(BotTranscriptEntry::assistant("a2", "New", Vec::new(), StopReason::Stop, None));
    runtime.complete_pending(token, Ok(snapshot));
    assert_eq!(live_view_text(&reopened), "2 entries fresh ok");
}

/// ts: reload keeps the conversation on screen, marked stale, instead of blanking it
#[test]
fn reload_keeps_the_conversation_on_screen_marked_stale_instead_of_blanking_it() {
    let opens = Rc::new(Cell::new(0u32));
    let opens_host = Rc::clone(&opens);
    let runtime = live_runtime(move |bot_id| {
        opens_host.set(opens_host.get() + 1);
        if opens_host.get() == 1 {
            LiveSubscribeReply::Ready(Ok(live_snapshot(bot_id, Some("Hello"))))
        } else {
            LiveSubscribeReply::Pending
        }
    });
    let view = runtime.use_live(Some("bot-1"));
    assert_eq!(live_view_text(&view), "1 entries fresh ok");
    view.reload();
    assert_eq!(live_view_text(&view), "1 entries stale ok");
    assert_eq!(opens.get(), 2);
    let token = runtime.last_pending_token().expect("reload subscribe pending");
    runtime.complete_pending(token, Ok(live_snapshot("bot-1", Some("Hello again"))));
    assert_eq!(live_view_text(&view), "1 entries fresh ok");
}

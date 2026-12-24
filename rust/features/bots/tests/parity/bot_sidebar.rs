//! port-of: renderer/main/bots/bot-sidebar.test.tsx
//!
//! The production Bot sidebar state machine + Rune view, driven through the real host boundary
//! (`BotSidebarHost`) and mounted in `Harness` for the accessible names, text, focus and menus
//! the TS tests assert on Testing Library.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use aiden_feature_bots::bot_sidebar::{
    BotBubble, BotBubbleHost, BotBubblePlacement, BotBubbleState, BotDefinition, BotFaceMarker, BotLiveSummary,
    BotSessionState, BotSidebarEvent, BotSidebarHost, BotSidebarState, BotTurnEnd, CREATE_BUTTON_KEY,
    DELETE_DIALOG_KEY, ListReply, MENU_KEY, MemoryPreferencesStorage, PINNED_KEY, PeerFeedBotAvatar, PeerFeedBotRow,
    PeerHostFeed, PeerHostFeedChange, PeerHostStatus, PeerHostView, PeerStatusKind, RemoteBotPhotoAsset,
    RemoteBotRowMarker, RemoteHostFeedMessage, RemoteOpenReply, RemotePhotoMarker, SummaryReply, bot_chat_route_bot_id,
    bot_sidebar_chat_command, bot_sidebar_harness_view, command_chat_shortcut_number, fold_for_search, is_bots_path,
    same_row_props,
};
use aiden_feature_bots::sidebar_preferences::{
    BotSidebarPreferences, parse_bot_sidebar_preferences, serialize_bot_sidebar_preferences,
};
use aiden_feature_bots::sprite::{BotAvatar, BotAvatarColor, BotAvatarShape, BotAvatarState};
use aiden_rune_test::Harness;
use rune::{Key, KeyEvent, Mods, Picked};

const NOW: i64 = 1_700_000_000_000;

// ---------------------------------------------------------------------------------------------
// Fixtures: a real BotSidebarHost over shared, mutable fixture data.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReadCall {
    List,
    Summary(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PhotoCall {
    host_id: String,
    resource_id: String,
    item_id: String,
}

#[derive(Default)]
struct HostData {
    profile: Option<String>,
    bots: Vec<BotDefinition>,
    summaries: std::collections::HashMap<String, BotLiveSummary>,
    summary_provider: Option<Rc<dyn Fn(&str) -> BotLiveSummary>>,
    list_fail: bool,
    list_error: String,
    list_pending: bool,
    pending_lists: Vec<u64>,
    hold_summary_bot: Option<String>,
    pending_summaries: Vec<(String, u64)>,
    reads: Vec<ReadCall>,
    pause_calls: Vec<String>,
    unpause_calls: Vec<String>,
    delete_calls: Vec<String>,
    pause_reply: Option<Result<BotSessionState, String>>,
    unpause_reply: Option<Result<BotSessionState, String>>,
    remote: aiden_feature_bots::bot_sidebar::RemoteBotsData,
    remote_photo_bytes: Option<Vec<u8>>,
    photo_calls: Vec<PhotoCall>,
    pending_remote_bot: Option<String>,
    remote_open_ok: bool,
    remote_open_calls: Vec<(String, String)>,
    pending_remote_opens: Vec<(u64, String, String)>,
    bubbles: BotBubbleState,
    bring_back_state: Option<BotBubbleState>,
    bubble_result_state: Option<BotBubbleState>,
    open_bubble_state: Option<BotBubbleState>,
    bring_back_calls: Vec<String>,
    bubble_calls: Vec<(String, Option<[f32; 4]>)>,
    open_bubble_calls: Vec<String>,
}

#[derive(Clone)]
struct TestHost {
    data: Rc<RefCell<HostData>>,
}

impl TestHost {
    fn new() -> Self {
        Self {
            data: Rc::new(RefCell::new(HostData {
                profile: Some("Sam".to_owned()),
                list_error: "Bots are busy".to_owned(),
                ..HostData::default()
            })),
        }
    }

    fn with_bots(bots: Vec<BotDefinition>) -> Self {
        let host = Self::new();
        host.set_bots(bots);
        host
    }

    fn set_bots(&self, bots: Vec<BotDefinition>) {
        self.data.borrow_mut().bots = bots;
    }

    fn set_summary(&self, summary: BotLiveSummary) {
        self.data.borrow_mut().summaries.insert(summary.bot_id.clone(), summary);
    }

    fn set_summary_provider(&self, f: impl Fn(&str) -> BotLiveSummary + 'static) {
        self.data.borrow_mut().summary_provider = Some(Rc::new(f));
    }

    fn set_list_fail(&self, fail: bool) {
        self.data.borrow_mut().list_fail = fail;
    }

    fn set_list_pending(&self, pending: bool) {
        self.data.borrow_mut().list_pending = pending;
    }

    fn set_hold_summary_bot(&self, bot: Option<&str>) {
        self.data.borrow_mut().hold_summary_bot = bot.map(str::to_owned);
    }

    fn set_pause(&self, reply: Result<BotSessionState, String>) {
        self.data.borrow_mut().pause_reply = Some(reply);
    }

    fn set_unpause(&self, reply: Result<BotSessionState, String>) {
        self.data.borrow_mut().unpause_reply = Some(reply);
    }

    fn set_remote(&self, remote: aiden_feature_bots::bot_sidebar::RemoteBotsData) {
        self.data.borrow_mut().remote = remote;
    }

    fn set_remote_photo(&self, bytes: Vec<u8>) {
        self.data.borrow_mut().remote_photo_bytes = Some(bytes);
    }

    fn set_remote_open_pending_bot(&self, bot: Option<&str>, ok: bool) {
        let mut d = self.data.borrow_mut();
        d.pending_remote_bot = bot.map(str::to_owned);
        d.remote_open_ok = ok;
    }

    fn set_bubbles(&self, state: BotBubbleState) {
        self.data.borrow_mut().bubbles = state;
    }

    fn set_bring_back_state(&self, state: BotBubbleState) {
        self.data.borrow_mut().bring_back_state = Some(state);
    }

    fn set_bubble_result_state(&self, state: BotBubbleState) {
        self.data.borrow_mut().bubble_result_state = Some(state);
    }

    fn reads(&self) -> Vec<ReadCall> {
        self.data.borrow().reads.clone()
    }
}

impl BotSidebarHost for TestHost {
    fn profile_name(&mut self) -> Option<String> {
        self.data.borrow().profile.clone()
    }

    fn list_bots(&mut self, request_id: u64) -> ListReply {
        let mut d = self.data.borrow_mut();
        d.reads.push(ReadCall::List);
        if d.list_pending {
            d.pending_lists.push(request_id);
            return ListReply::Pending(request_id);
        }
        if d.list_fail {
            return ListReply::Ready(Err(d.list_error.clone()));
        }
        ListReply::Ready(Ok(d.bots.clone()))
    }

    fn live_summary(&mut self, bot_id: &str, read_id: u64) -> SummaryReply {
        let mut d = self.data.borrow_mut();
        d.reads.push(ReadCall::Summary(bot_id.to_owned()));
        if d.hold_summary_bot.as_deref() == Some(bot_id) {
            d.pending_summaries.push((bot_id.to_owned(), read_id));
            return SummaryReply::Pending(read_id);
        }
        if let Some(provider) = d.summary_provider.clone() {
            return SummaryReply::Ready(provider(bot_id));
        }
        SummaryReply::Ready(d.summaries.get(bot_id).cloned().unwrap_or_else(|| BotLiveSummary::idle(bot_id)))
    }

    fn pause_bot(&mut self, bot_id: &str) -> Result<BotSessionState, String> {
        let mut d = self.data.borrow_mut();
        d.pause_calls.push(bot_id.to_owned());
        d.pause_reply.clone().unwrap_or_else(|| Ok(BotSessionState::paused(1, "mac")))
    }

    fn unpause_bot(&mut self, bot_id: &str) -> Result<BotSessionState, String> {
        let mut d = self.data.borrow_mut();
        d.unpause_calls.push(bot_id.to_owned());
        d.unpause_reply.clone().unwrap_or(Ok(BotSessionState::Idle))
    }

    fn delete_bot(&mut self, bot_id: &str) -> Result<(), String> {
        let mut d = self.data.borrow_mut();
        d.delete_calls.push(bot_id.to_owned());
        d.bots.retain(|bot| bot.id != bot_id);
        Ok(())
    }

    fn remote_bots_data(&mut self) -> aiden_feature_bots::bot_sidebar::RemoteBotsData {
        self.data.borrow().remote.clone()
    }

    fn remote_bot_photo(&mut self, host_id: &str, bot_id: &str, asset_revision: &str) -> Option<Vec<u8>> {
        let mut d = self.data.borrow_mut();
        d.photo_calls.push(PhotoCall {
            host_id: host_id.to_owned(),
            resource_id: bot_id.to_owned(),
            item_id: asset_revision.to_owned(),
        });
        d.remote_photo_bytes.clone()
    }

    fn open_remote_bot_chat(&mut self, host_id: &str, bot_id: &str, request_id: u64) -> RemoteOpenReply {
        let mut d = self.data.borrow_mut();
        d.remote_open_calls.push((host_id.to_owned(), bot_id.to_owned()));
        if d.pending_remote_bot.as_deref() == Some(bot_id) {
            d.pending_remote_opens.push((request_id, host_id.to_owned(), bot_id.to_owned()));
            return RemoteOpenReply::Pending(request_id);
        }
        if d.remote_open_ok {
            RemoteOpenReply::Ready(Ok(format!("chat-{bot_id}")))
        } else {
            RemoteOpenReply::Ready(Err("That Bot's chat could not be opened.".to_owned()))
        }
    }

    fn bubbles_state(&mut self) -> BotBubbleState {
        self.data.borrow().bubbles.clone()
    }

    fn bubbles_bring_back(&mut self, bot_id: &str) -> BotBubbleState {
        let mut d = self.data.borrow_mut();
        d.bring_back_calls.push(bot_id.to_owned());
        d.bring_back_state.clone().unwrap_or_else(|| d.bubbles.clone())
    }

    fn bubbles_bubble(&mut self, bot_id: &str, source_rect: Option<[f32; 4]>) -> BotBubbleState {
        let mut d = self.data.borrow_mut();
        d.bubble_calls.push((bot_id.to_owned(), source_rect));
        d.bubble_result_state.clone().unwrap_or_else(|| d.bubbles.clone())
    }

    fn bubbles_open(&mut self, bot_id: &str) -> BotBubbleState {
        let mut d = self.data.borrow_mut();
        d.open_bubble_calls.push(bot_id.to_owned());
        d.open_bubble_state.clone().unwrap_or_else(|| d.bubbles.clone())
    }
}

fn planner() -> BotDefinition {
    BotDefinition::new("bot-1", "Planner", Some("Plans trips"), 1)
}
fn inbox_helper() -> BotDefinition {
    BotDefinition::new("bot-2", "Inbox Helper", Some("Email"), 1)
}
fn scout() -> BotDefinition {
    BotDefinition::new("bot-3", "Scout", Some("Finds places"), 1)
}
fn moss() -> BotDefinition {
    BotDefinition::new("bot-4", "Moss", Some("Garden"), 1)
}

fn summary_of(bot_id: &str) -> BotLiveSummary {
    BotLiveSummary::idle(bot_id)
}

struct Mounted {
    h: Harness<BotSidebarState>,
    storage: MemoryPreferencesStorage,
}

fn state_from(host: TestHost, raw: Option<&str>, route: &str) -> (BotSidebarState, MemoryPreferencesStorage) {
    let storage = MemoryPreferencesStorage::new(raw);
    let mut state = BotSidebarState::new(Box::new(host), Rc::new(storage.clone()), Rc::new(|| NOW));
    state.route = route.to_owned();
    if !is_bots_path(route) {
        state.remember_route(route);
    }
    state.mount();
    (state, storage)
}

fn mount_raw(host: TestHost, raw: Option<&str>, route: &str) -> Mounted {
    let (state, storage) = state_from(host.clone(), raw, route);
    let mut h = Harness::mount(state, bot_sidebar_harness_view, (520.0, 1000.0), false);
    h.settle();
    Mounted { h, storage }
}

fn mount_bots(host: TestHost) -> Mounted {
    mount_raw(host, None, "/bots")
}

// ---------------------------------------------------------------------------------------------
// Harness queries: the same shape as the TS Testing Library helpers.
// ---------------------------------------------------------------------------------------------

fn picked<S: 'static>(h: &Harness<S>, key: &str) -> Option<Picked> {
    let node = h.by_key(key)?;
    let [x, y, w, hh] = node.info.rect;
    h.rt.element_at(x + w / 2.0, y + hh / 2.0)
}

fn marker<T: Any + Clone + Send + Sync, S: 'static>(h: &Harness<S>, key: &str) -> Option<T> {
    picked(h, key).and_then(|p| p.data::<T>().cloned())
}

fn elements_under<S: 'static>(h: &Harness<S>, key: &str) -> Vec<rune::runtime::ElementInfo> {
    let Some(root) = h.by_key(key) else { return Vec::new() };
    let prefix = format!("{}/", root.info.path);
    let exact = root.info.path.clone();
    h.elements().into_iter().filter(|e| e.path == exact || e.path.starts_with(&prefix)).collect()
}

fn row_texts<S: 'static>(h: &Harness<S>, bot_id: &str) -> Vec<String> {
    elements_under(h, &aiden_feature_bots::bot_sidebar::row_key(bot_id)).into_iter().filter_map(|e| e.text).collect()
}

fn row_has_text<S: 'static>(h: &Harness<S>, bot_id: &str, wanted: &str) -> bool {
    row_texts(h, bot_id).iter().any(|t| t == wanted)
}

fn row_has_unread_dot<S: 'static>(h: &Harness<S>, bot_id: &str) -> bool {
    elements_under(h, &aiden_feature_bots::bot_sidebar::row_key(bot_id))
        .into_iter()
        .any(|e| e.role == "img" && e.label.as_deref() == Some("Unread"))
}

fn row_order(h: &Harness<BotSidebarState>) -> Vec<String> {
    h.state().visible_rows().into_iter().map(|r| r.bot.name).collect()
}

fn button_named<S: 'static>(h: &Harness<S>, name: &str) -> Option<aiden_rune_test::Node> {
    h.all_by_role("button").into_iter().find(|n| n.name() == Some(name))
}

fn button_whose_name<S: 'static>(h: &Harness<S>, pred: impl Fn(&str) -> bool) -> Option<aiden_rune_test::Node> {
    h.all_by_role("button").into_iter().find(|n| n.name().is_some_and(&pred))
}

fn click_el<S: 'static>(h: &mut Harness<S>, node: aiden_rune_test::Node) {
    h.click_node(&node);
    h.settle();
}

fn click_button<S: 'static>(h: &mut Harness<S>, name: &str) {
    let node = button_named(h, name).unwrap_or_else(|| panic!("button {name} not found"));
    click_el(h, node);
}

fn click_menu_item<S: 'static>(h: &mut Harness<S>, name: &str) {
    let node = h
        .all_by_role("menuitem")
        .into_iter()
        .find(|n| n.name() == Some(name))
        .unwrap_or_else(|| panic!("menuitem {name} not found"));
    click_el(h, node);
}

fn menu_item_labels<S: 'static>(h: &Harness<S>) -> Vec<String> {
    h.all_by_role("menuitem").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn send_key<S: 'static>(h: &mut Harness<S>, key: Key, mods: Mods) {
    h.rt.key(KeyEvent { key, mods });
    h.rt.frame(0.0);
    h.settle();
}

fn shift_f10<S: 'static>(h: &mut Harness<S>) {
    send_key(h, Key::Function(10), Mods { shift: true, ..Mods::default() });
}

fn focused_key<S: 'static>(h: &Harness<S>) -> Option<String> {
    h.focused().map(|k| k.rsplit('/').next().unwrap_or_default().to_owned())
}

fn a11y_node<S: 'static>(h: &Harness<S>, key: &str) -> Option<serde_json::Value> {
    fn find(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(|k| k.as_str()).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return Some(v.clone());
        }
        match v {
            serde_json::Value::Array(items) => items.iter().find_map(|i| find(i, key)),
            serde_json::Value::Object(o) => o.values().find_map(|i| find(i, key)),
            _ => None,
        }
    }
    find(&h.a11y(), key)
}

fn current_is_page<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    a11y_node(h, key).and_then(|n| n.get("current").cloned()).is_some_and(|c| c == "page")
}

fn is_busy<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    let suffix = format!("/{key}");
    let tree = h.rt.accessibility_tree();
    tree.nodes
        .iter()
        .find(|(_, n)| n.author_id().is_some_and(|a| a == key || a.ends_with(&suffix)))
        .is_some_and(|(_, n)| n.is_busy())
}

fn all_visible_text<S: 'static>(h: &Harness<S>) -> String {
    h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

fn role_texts<S: 'static>(h: &Harness<S>, role: &str) -> Vec<String> {
    let mut out = Vec::new();
    for node in h.all_by_role(role) {
        let key = node.key().to_owned();
        let mut text = elements_under(h, &key).into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            text = node.name().unwrap_or_default().to_owned();
        }
        out.push(text);
    }
    out
}

fn status_text<S: 'static>(h: &Harness<S>) -> String {
    role_texts(h, "status").join(" | ")
}

fn alert_texts<S: 'static>(h: &Harness<S>) -> Vec<String> {
    role_texts(h, "alert")
}

fn heading_exists<S: 'static>(h: &Harness<S>, name: &str) -> bool {
    h.all_by_role("heading").iter().any(|n| n.name() == Some(name))
}

fn dialog_is_open<S: 'static>(h: &Harness<S>) -> bool {
    h.by_key(DELETE_DIALOG_KEY).is_some()
}

fn prefs(since: i64, pinned: Option<&str>, last_viewed: &[(&str, i64)], seen: &[(&str, i64)]) -> String {
    let mut p = BotSidebarPreferences {
        since,
        pinned_bot_id: pinned.map(str::to_owned),
        last_viewed: Default::default(),
        seen_reply_at: Default::default(),
    };
    for (id, at) in last_viewed {
        p.last_viewed.insert((*id).to_owned(), *at);
    }
    for (id, at) in seen {
        p.seen_reply_at.insert((*id).to_owned(), *at);
    }
    serialize_bot_sidebar_preferences(&p)
}

fn stored_prefs(storage: &MemoryPreferencesStorage) -> BotSidebarPreferences {
    parse_bot_sidebar_preferences(storage.raw().as_deref(), NOW)
}

fn bubble_state(host: BotBubbleHost, bubbles: &[&str], recents: &[&str]) -> BotBubbleState {
    BotBubbleState {
        bubbles: bubbles
            .iter()
            .map(|id| BotBubble {
                bot_id: (*id).to_owned(),
                placement: BotBubblePlacement { side: "right", y: 0.2, display_id: None },
            })
            .collect(),
        open_bot_id: None,
        recents: recents.iter().map(|s| (*s).to_owned()).collect(),
        settings: Default::default(),
        host,
        float_over_apps_available: false,
    }
}

fn host_view(id: &str, name: &str, features: &[&str], capabilities: &[&str]) -> PeerHostView {
    PeerHostView {
        id: id.to_owned(),
        name: name.to_owned(),
        enabled: true,
        features: features.iter().map(|s| (*s).to_owned()).collect(),
        capabilities: capabilities.iter().map(|s| (*s).to_owned()).collect(),
    }
}

fn connected_status(host_id: &str) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation: 1,
        kind: PeerStatusKind::Connected,
        feed: "live".to_owned(),
        stale: false,
    }
}

fn studio(features: &[&str], capabilities: &[&str]) -> PeerHostView {
    host_view("host-b", "Studio", features, capabilities)
}

fn all_bot_grants() -> [&'static str; 4] {
    ["chat:read", "chat:write", "bot:read", "bot:write"]
}

fn feed_row(id: &str, name: &str, session_state: Option<&str>) -> PeerFeedBotRow {
    PeerFeedBotRow::new(id, name, session_state)
}

fn remote_data(host: PeerHostView, feed: PeerHostFeed) -> aiden_feature_bots::bot_sidebar::RemoteBotsData {
    let mut feeds = std::collections::HashMap::new();
    feeds.insert(feed.host_id.clone(), feed);
    aiden_feature_bots::bot_sidebar::RemoteBotsData {
        statuses: vec![connected_status(&host.id)],
        hosts: vec![host],
        feeds,
    }
}

fn remote_row_marker(h: &Harness<BotSidebarState>, host_id: &str, bot_id: &str) -> RemoteBotRowMarker {
    marker(h, &aiden_feature_bots::bot_sidebar::remote_row_key(host_id, bot_id))
        .unwrap_or_else(|| panic!("remote row {host_id}/{bot_id}"))
}

// ---------------------------------------------------------------------------------------------
// Tests (1:1 with renderer/main/bots/bot-sidebar.test.tsx, in file order).
// ---------------------------------------------------------------------------------------------

/// ts: rows show each Bot's last message, newest activity first, in plain words
#[test]
fn rows_show_each_bots_last_message_newest_activity_first_in_plain_words() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout()]);
    for (id, preview, updated) in
        [("bot-1", "Lisbon in May", 100), ("bot-2", "Inbox is clear", 300), ("bot-3", "Found two cafés", 200)]
    {
        let mut s = summary_of(id);
        s.preview = Some(preview.to_owned());
        s.updated_at = Some(updated);
        host.set_summary(s);
    }
    let m = mount_bots(host);
    let h = &m.h;
    assert_eq!(row_order(h), vec!["Inbox Helper", "Scout", "Planner"]);
    assert!(row_has_text(h, "bot-1", "Lisbon in May"));
    // only Bots in this sidebar (no Primary navigation).
    assert!(h.by_role("navigation", "Primary").is_none());
    let text = all_visible_text(h);
    for jargon in ["Pi", "provider", "workspace", "capabilit", "canonical"] {
        let lower = text.to_lowercase();
        assert!(!lower.contains(&jargon.to_lowercase()), "found {jargon} in {text}");
    }
}

/// ts: a working Bot's face works and its line reads Thinking…, and Needs you appears as soon as it asks
#[test]
fn a_working_bots_face_works_and_its_line_reads_thinking_and_needs_you_appears_as_soon_as_it_asks() {
    let asking = Rc::new(RefCell::new(false));
    let asking2 = asking.clone();
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    host.set_summary_provider(move |bot_id| {
        if bot_id == "bot-1" {
            let mut s = summary_of("bot-1");
            s.state = BotSessionState::running("s1");
            s.needs_you = *asking2.borrow();
            s
        } else {
            let mut s = summary_of("bot-2");
            s.preview = Some("Inbox is clear".to_owned());
            s
        }
    });
    let m = mount_bots(host);
    let mut h = m.h;
    assert!(row_has_text(&h, "bot-1", "Thinking…"));
    let face = marker::<BotFaceMarker, _>(&h, &aiden_feature_bots::bot_sidebar::face_key("bot-1")).unwrap();
    assert_eq!(face.state, BotAvatarState::Thinking);
    assert!(face.working);
    assert!(face.live);
    // resting Bot's sidebar face is static.
    let resting = marker::<BotFaceMarker, _>(&h, &aiden_feature_bots::bot_sidebar::face_key("bot-2")).unwrap();
    assert!(!resting.live);
    assert!(!resting.working);
    assert_eq!(resting.state, BotAvatarState::Idle);

    *asking.borrow_mut() = true;
    h.update(|s, _| s.handle_event(BotSidebarEvent::BotsAttention { bot_id: "bot-1".to_owned() }));
    assert!(row_has_text(&h, "bot-1", "Needs you"));
    h.update(|s, _| s.tick(s.clock_ms + 300));
    h.settle();
    let waiting = marker::<BotFaceMarker, _>(&h, &aiden_feature_bots::bot_sidebar::face_key("bot-1")).unwrap();
    assert_eq!(waiting.state, BotAvatarState::Waiting);
    assert!(row_has_text(&h, "bot-1", "Waiting for you"));
    assert!(!row_has_text(&h, "bot-2", "Needs you"));
    assert!(button_whose_name(&h, |n| n.starts_with("Planner") && n.contains("Needs you")).is_some());
}

/// ts: a sidebar face shows error when its turn failed, and a stopped turn rests without a done moment
#[test]
fn a_sidebar_face_shows_error_when_its_turn_failed_and_a_stopped_turn_rests_without_a_done_moment() {
    let running = Rc::new(RefCell::new(true));
    let running2 = running.clone();
    let ends: Rc<RefCell<std::collections::HashMap<String, BotTurnEnd>>> = Rc::new(RefCell::new(Default::default()));
    let ends2 = ends.clone();
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    host.set_summary_provider(move |bot_id| {
        let mut s = summary_of(bot_id);
        if *running2.borrow() {
            s.state = BotSessionState::running("s1");
        } else if let Some(end) = ends2.borrow().get(bot_id).copied() {
            s.last_turn_end = Some(end);
        }
        s
    });
    let m = mount_bots(host);
    let mut h = m.h;
    let face_state = |h: &Harness<BotSidebarState>, id: &str| {
        marker::<BotFaceMarker, _>(h, &aiden_feature_bots::bot_sidebar::face_key(id)).unwrap().state
    };
    assert_eq!(face_state(&h, "bot-1"), BotAvatarState::Thinking);
    assert_eq!(face_state(&h, "bot-2"), BotAvatarState::Thinking);
    let mut seen_inbox: Vec<BotAvatarState> = vec![BotAvatarState::Thinking];
    ends.borrow_mut().insert("bot-1".to_owned(), BotTurnEnd::Failed);
    ends.borrow_mut().insert("bot-2".to_owned(), BotTurnEnd::Stopped);
    *running.borrow_mut() = false;
    h.update(|s, _| {
        s.handle_event(BotSidebarEvent::BotsAttention { bot_id: "bot-1".to_owned() });
        s.handle_event(BotSidebarEvent::BotsAttention { bot_id: "bot-2".to_owned() });
    });
    h.settle();
    assert_eq!(face_state(&h, "bot-1"), BotAvatarState::Error);
    assert_eq!(face_state(&h, "bot-2"), BotAvatarState::Idle);
    seen_inbox.push(face_state(&h, "bot-2"));
    // Past the length of a done moment, the stopped Bot never showed one.
    for _ in 0..17 {
        h.update(|s, _| s.advance_clock(100));
        let state = face_state(&h, "bot-2");
        if seen_inbox.last() != Some(&state) {
            seen_inbox.push(state);
        }
    }
    h.settle();
    assert!(!seen_inbox.contains(&BotAvatarState::Done), "Inbox Helper states: {seen_inbox:?}");
    let inbox = marker::<BotFaceMarker, _>(&h, &aiden_feature_bots::bot_sidebar::face_key("bot-2")).unwrap();
    assert!(!inbox.live);
    assert_eq!(face_state(&h, "bot-1"), BotAvatarState::Idle, "the error moment passes");
}

/// ts: a reply since the person last looked shows an unread dot, but not on the open Bot or on replies from before the sidebar existed
#[test]
fn a_reply_since_the_person_last_looked_shows_an_unread_dot_but_not_on_the_open_bot_or_on_replies_from_before_the_sidebar_existed()
 {
    let raw = prefs(1_000, None, &[("bot-2", 5_000)], &[("bot-2", 5_000)]);
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout()]);
    for (id, reply, updated) in [("bot-1", 9_000, 9_000), ("bot-2", 6_000, 6_000), ("bot-3", 500, 500)] {
        let mut s = summary_of(id);
        s.last_reply_at = Some(reply);
        s.updated_at = Some(updated);
        host.set_summary(s);
    }
    let m = mount_raw(host, Some(&raw), "/bots/bot-1");
    let mut h = m.h;
    assert!(row_has_unread_dot(&h, "bot-2"));
    assert!(button_whose_name(&h, |n| n.starts_with("Inbox Helper") && n.contains("Unread")).is_some());
    assert!(!row_has_unread_dot(&h, "bot-1"), "the open Bot");
    assert!(!row_has_unread_dot(&h, "bot-3"), "a reply from before the sidebar existed");
    assert!(current_is_page(&h, &aiden_feature_bots::bot_sidebar::row_key("bot-1")));

    let inbox_btn = button_whose_name(&h, |n| n.starts_with("Inbox Helper")).unwrap();
    click_el(&mut h, inbox_btn);
    assert_eq!(h.state().route, "/bots/bot-2/chat");
    // the chat page for Inbox Helper is open.
    let chat_bot = bot_chat_route_bot_id(&h.state().route).unwrap();
    assert_eq!(chat_bot, "bot-2");
    assert!(h.state().bots_data.as_ref().unwrap().iter().any(|b| b.id == chat_bot && b.name == "Inbox Helper"));
    h.update(|s, _| s.navigate_to("/bots/bot-1"));
    h.settle();
    assert!(current_is_page(&h, &aiden_feature_bots::bot_sidebar::row_key("bot-1")));
    assert!(!row_has_unread_dot(&h, "bot-2"), "viewing its chat marked it read");
}

/// ts: leaving a chat while a reply still streams shows that reply as unread once it finishes
#[test]
fn leaving_a_chat_while_a_reply_still_streams_shows_that_reply_as_unread_once_it_finishes() {
    let replied = NOW - 60_000;
    let stream_started = NOW - 30_000;
    let planner_reply = Rc::new(RefCell::new(replied));
    let reply2 = planner_reply.clone();
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    host.set_summary_provider(move |bot_id| {
        let mut s = summary_of(bot_id);
        if bot_id == "bot-1" {
            let at = *reply2.borrow();
            s.last_reply_at = Some(at);
            s.updated_at = Some(at);
        }
        s
    });
    let m = mount_raw(host, None, "/bots/bot-1/chat");
    let mut h = m.h;
    assert_eq!(bot_chat_route_bot_id(&h.state().route).as_deref(), Some("bot-1"));
    assert_eq!(stored_prefs(&m.storage).seen_reply_at.get("bot-1"), Some(&replied));
    let inbox_btn = button_whose_name(&h, |n| n.starts_with("Inbox Helper")).unwrap();
    click_el(&mut h, inbox_btn);
    assert_eq!(h.state().route, "/bots/bot-2/chat");
    let chat_bot = bot_chat_route_bot_id(&h.state().route).unwrap();
    assert!(h.state().bots_data.as_ref().unwrap().iter().any(|b| b.id == chat_bot && b.name == "Inbox Helper"));
    assert!(!row_has_unread_dot(&h, "bot-1"), "nothing new yet");
    *planner_reply.borrow_mut() = stream_started;
    h.update(|s, _| s.handle_event(BotSidebarEvent::BotsAttention { bot_id: "bot-1".to_owned() }));
    h.settle();
    assert!(row_has_unread_dot(&h, "bot-1"));
}

/// ts: Needs you outranks the unread dot, and the row still tells a screen reader it is unread
#[test]
fn needs_you_outranks_the_unread_dot_and_the_row_still_tells_a_screen_reader_it_is_unread() {
    let raw = prefs(1_000, None, &[], &[]);
    let host = TestHost::with_bots(vec![planner()]);
    let mut s = summary_of("bot-1");
    s.needs_you = true;
    s.last_reply_at = Some(9_000);
    host.set_summary(s);
    let m = mount_raw(host, Some(&raw), "/bots");
    let h = m.h;
    assert!(row_has_text(&h, "bot-1", "Needs you"));
    assert!(!row_has_unread_dot(&h, "bot-1"), "no dot beside Needs you");
    assert!(
        button_whose_name(&h, |n| n.starts_with("Planner") && n.contains("Needs you") && n.contains("Unread"))
            .is_some()
    );
}

/// ts: a Needs-you change re-reads only that Bot, and an older answer that arrives late never replaces a newer one
#[test]
fn a_needs_you_change_rereads_only_that_bot_and_an_older_answer_that_arrives_late_never_replaces_a_newer_one() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    let m = mount_bots(host.clone());
    let mut h = m.h;
    assert_eq!(host.reads().iter().filter(|r| matches!(r, ReadCall::Summary(_))).count(), 2);
    let before = host.reads().len();
    host.set_hold_summary_bot(Some("bot-1"));
    h.update(|s, _| s.handle_event(BotSidebarEvent::BotsAttention { bot_id: "bot-1".to_owned() }));
    h.settle();
    assert_eq!(host.data.borrow().pending_summaries.len(), 1);
    h.update(|s, _| s.handle_event(BotSidebarEvent::BotsAttention { bot_id: "bot-1".to_owned() }));
    h.settle();
    assert_eq!(host.data.borrow().pending_summaries.len(), 2);
    let pending = host.data.borrow().pending_summaries.clone();
    let (second_bot, second_read) = pending[1].clone();
    let (first_bot, first_read) = pending[0].clone();
    let mut needs = summary_of("bot-1");
    needs.needs_you = true;
    h.update(|s, _| s.complete_summary_read(&second_bot, second_read, needs.clone()));
    h.settle();
    assert!(row_has_text(&h, "bot-1", "Needs you"));
    h.update(|s, _| {
        s.complete_summary_read(&first_bot, first_read, summary_of("bot-1"));
        s.tick(s.clock_ms + 30);
    });
    h.settle();
    assert!(row_has_text(&h, "bot-1", "Needs you"), "the late, older answer is dropped");
    let reads: Vec<String> = host
        .reads()
        .into_iter()
        .skip(before)
        .filter_map(|r| match r {
            ReadCall::List => Some("bots:list".to_owned()),
            ReadCall::Summary(id) => Some(format!("bots:live:summary {id}")),
        })
        .collect();
    assert_eq!(reads, vec!["bots:live:summary bot-1", "bots:live:summary bot-1"], "no other Bot and no list re-read");
}

/// ts: an interrupted Bot and a paused one read differently, and one without a model says it needs one
#[test]
fn an_interrupted_bot_and_a_paused_one_read_differently_and_one_without_a_model_says_it_needs_one() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout()]);
    let mut s1 = summary_of("bot-1");
    s1.preview = Some("Reading your calendar".to_owned());
    s1.state = BotSessionState::Interrupted { submission_id: "s1".to_owned() };
    host.set_summary(s1);
    let mut s2 = summary_of("bot-2");
    s2.state = BotSessionState::NeedsModel;
    host.set_summary(s2);
    let mut s3 = summary_of("bot-3");
    s3.preview = Some("Found three cafés".to_owned());
    s3.state = BotSessionState::Paused { since: 1, by: "phone".to_owned(), interrupted: Some("s9".to_owned()) };
    host.set_summary(s3);
    let m = mount_bots(host);
    let h = m.h;
    assert!(row_has_text(&h, "bot-1", "Interrupted — tap to resume"));
    assert!(!row_has_text(&h, "bot-1", "Reading your calendar"));
    assert!(row_has_text(&h, "bot-2", "Needs an AI model"));
    assert!(row_has_text(&h, "bot-3", "Paused"), "a pause outranks the reply it cut short");
    assert!(!row_has_text(&h, "bot-3", "Found three cafés"));
}

/// ts: a row's menu pauses its Bot, and a paused Bot's menu resumes it
#[test]
fn a_rows_menu_pauses_its_bot_and_a_paused_bots_menu_resumes_it() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    host.set_summary(BotLiveSummary { state: BotSessionState::paused(1, "mac"), ..summary_of("bot-2") });
    host.set_pause(Ok(BotSessionState::paused(1, "mac")));
    host.set_unpause(Ok(BotSessionState::Idle));
    let m = mount_bots(host.clone());
    let mut h = m.h;
    assert!(row_has_text(&h, "bot-2", "Paused"));

    assert!(h.context_click(&aiden_feature_bots::bot_sidebar::row_key("bot-1")));
    h.settle();
    click_menu_item(&mut h, "Pause Bot");
    assert_eq!(host.data.borrow().pause_calls, vec!["bot-1"]);

    h.focus(&aiden_feature_bots::bot_sidebar::more_key("bot-2"));
    h.press("Enter");
    h.settle();
    assert!(h.all_by_role("menuitem").iter().all(|n| n.name() != Some("Pause Bot")));
    click_menu_item(&mut h, "Resume Bot");
    assert_eq!(host.data.borrow().unpause_calls, vec!["bot-2"]);
}

/// ts: tapping a row opens that Bot's chat, and its context menu and ••• offer the Bot menu
#[test]
fn tapping_a_row_opens_that_bots_chat_and_its_context_menu_and_offer_the_bot_menu() {
    let m = mount_bots(TestHost::with_bots(vec![planner(), inbox_helper()]));
    let mut h = m.h;
    let inbox_btn = button_whose_name(&h, |n| n.starts_with("Inbox Helper")).unwrap();
    click_el(&mut h, inbox_btn);
    assert_eq!(h.state().route, "/bots/bot-2/chat");

    assert!(h.context_click(&aiden_feature_bots::bot_sidebar::row_key("bot-1")));
    h.settle();
    assert_eq!(menu_item_labels(&h), vec!["Pin to top", "Pause Bot", "Delete Bot"]);
    assert!(h.by_key(MENU_KEY).is_some());
    send_key(&mut h, Key::Escape, Mods::default());
    assert!(h.by_key(MENU_KEY).is_none());

    h.focus(&aiden_feature_bots::bot_sidebar::more_key("bot-2"));
    h.press("Enter");
    h.settle();
    click_menu_item(&mut h, "Delete Bot");
    assert!(dialog_is_open(&h));
    assert!(heading_exists(&h, "Delete Inbox Helper?"));
}

/// ts: Pin to top shows the Bot large above the rows, Unpin puts it back, and a deleted pinned Bot leaves no hero
#[test]
fn pin_to_top_shows_the_bot_large_above_the_rows_unpin_puts_it_back_and_a_deleted_pinned_bot_leaves_no_hero() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    let m = mount_bots(host.clone());
    let mut h = m.h;
    let inbox_btn = button_whose_name(&h, |n| n.starts_with("Inbox Helper")).unwrap();
    h.context_click(&aiden_feature_bots::bot_sidebar::row_key("bot-2"));
    h.settle();
    let _ignored = inbox_btn;
    click_menu_item(&mut h, "Pin to top");
    assert!(h.by_role("region", "Pinned Bot").is_some());
    assert!(button_under(h.by_key(PINNED_KEY).unwrap().info.path.as_str(), &h, "Inbox Helper").is_some());
    assert_eq!(row_order(&h), vec!["Planner"], "a pinned Bot is not listed twice");

    h.focus(&aiden_feature_bots::bot_sidebar::more_key("bot-2"));
    h.press("Enter");
    h.settle();
    click_menu_item(&mut h, "Unpin");
    assert!(h.by_role("region", "Pinned Bot").is_none());
    assert_eq!(row_order(&h), vec!["Inbox Helper", "Planner"]);

    h.context_click(&aiden_feature_bots::bot_sidebar::row_key("bot-2"));
    h.settle();
    click_menu_item(&mut h, "Pin to top");
    assert!(h.by_role("region", "Pinned Bot").is_some());
    host.set_bots(vec![planner()]);
    h.update(|s, _| s.refresh_bots());
    h.settle();
    assert!(h.by_role("region", "Pinned Bot").is_none());
    assert_eq!(stored_prefs(&m.storage).pinned_bot_id, None);
}

fn button_under<S: 'static>(section_path: &str, h: &Harness<S>, name_prefix: &str) -> Option<aiden_rune_test::Node> {
    h.all_by_role("button").into_iter().find(|n| {
        n.info.path.starts_with(&format!("{section_path}/"))
            && n.name().is_some_and(|name| name.starts_with(name_prefix))
    })
}

/// ts: search narrows rows by name, subtitle or last message, finds the pinned Bot, and Clear brings everything back
#[test]
fn search_narrows_rows_by_name_subtitle_or_last_message_finds_the_pinned_bot_and_clear_brings_everything_back() {
    let raw = prefs(1, Some("bot-3"), &[], &[]);
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout()]);
    let mut s = summary_of("bot-1");
    s.preview = Some("Lisbon in May".to_owned());
    host.set_summary(s);
    let m = mount_raw(host, Some(&raw), "/bots");
    let mut h = m.h;
    assert!(h.by_role("region", "Pinned Bot").is_some());
    assert!(row_has_text(&h, "bot-1", "Lisbon in May"));
    click_button(&mut h, "Search Bots");
    let search = h.by_role("searchbox", "Search Bots").unwrap();
    assert_eq!(focused_key(&h).as_deref(), Some("bots-search"));
    let _ignored = search;

    h.update(|s, _| s.set_query("email"));
    h.settle();
    assert_eq!(row_order(&h), vec!["Inbox Helper"]);
    h.update(|s, _| s.set_query("lisbon"));
    h.settle();
    assert_eq!(row_order(&h), vec!["Planner"]);
    h.update(|s, _| s.set_query("places"));
    h.settle();
    assert!(h.by_role("region", "Pinned Bot").is_none());
    assert_eq!(row_order(&h), vec!["Scout"]);
    h.update(|s, _| s.set_query("zebra"));
    h.settle();
    assert!(status_text(&h).contains("No matching Bots"));
    click_button(&mut h, "Clear search");
    assert_eq!(row_order(&h), vec!["Inbox Helper", "Planner"]);
    assert!(h.by_role("region", "Pinned Bot").is_some());
}

/// ts: Escape clears the search, then closes it and gives focus back to Search
#[test]
fn escape_clears_the_search_then_closes_it_and_gives_focus_back_to_search() {
    let m = mount_bots(TestHost::with_bots(vec![planner(), inbox_helper()]));
    let mut h = m.h;
    assert!(button_whose_name(&h, |n| n.starts_with("Planner")).is_some());
    click_button(&mut h, "Search Bots");
    assert!(h.by_role("searchbox", "Search Bots").is_some());
    assert_eq!(focused_key(&h).as_deref(), Some("bots-search"));
    h.update(|s, _| s.set_query("inbox"));
    h.settle();
    send_key(&mut h, Key::Escape, Mods::default());
    assert_eq!(h.state().query(), "");
    assert_eq!(row_order(&h), vec!["Inbox Helper", "Planner"]);
    send_key(&mut h, Key::Escape, Mods::default());
    assert!(h.by_role("searchbox", "Search Bots").is_none());
    assert_eq!(focused_key(&h).as_deref(), Some("bots-search-button"));
}

/// ts: while the Bots load the sidebar shows placeholders, and a failed load offers Try again
#[test]
fn while_the_bots_load_the_sidebar_shows_placeholders_and_a_failed_load_offers_try_again() {
    let host = TestHost::new();
    host.set_list_pending(true);
    let m = mount_bots(host.clone());
    let mut h = m.h;
    assert!(h.by_role("status", "Loading Bots").is_some());
    let request_id = host.data.borrow().pending_lists[0];
    h.update(|s, _| s.complete_bots_list(request_id, Ok(vec![planner()])));
    h.settle();
    assert!(h.by_role("button", "Planner").is_some() || button_whose_name(&h, |n| n.starts_with("Planner")).is_some());
    drop(h);

    let host2 = TestHost::new();
    host2.set_list_fail(true);
    let m2 = mount_bots(host2.clone());
    let mut h2 = m2.h;
    assert_eq!(h2.all_by_role("alert").len(), 1);
    assert!(alert_texts(&h2).iter().any(|t| t.contains("Your Bots couldn’t be loaded")));
    host2.set_list_fail(false);
    host2.set_bots(vec![planner()]);
    let retry = button_named(&h2, "Try again").unwrap();
    click_el(&mut h2, retry);
    assert!(button_whose_name(&h2, |n| n.starts_with("Planner")).is_some());
}

/// ts: ‹ returns to the last page outside Bots, and the footer opens Profile and Connect apps
#[test]
fn back_returns_to_the_last_page_outside_bots_and_the_footer_opens_profile_and_connect_apps() {
    let host = TestHost::with_bots(vec![planner()]);
    let storage = MemoryPreferencesStorage::new(None);
    let mut state = BotSidebarState::new(Box::new(host), Rc::new(storage), Rc::new(|| NOW));
    state.remember_route("/scheduled");
    state.remember_route("/bots/bot-1/chat");
    state.mount();
    let mut h = Harness::mount(state, bot_sidebar_harness_view, (520.0, 1000.0), false);
    h.settle();
    click_button(&mut h, "Back to Aiden");
    assert_eq!(h.state().route, "/scheduled");
    let profile = button_named(&h, "Sam, Profile").unwrap();
    let initials: Vec<String> =
        elements_under(&h, &profile.key().to_owned()).into_iter().filter_map(|e| e.text).collect();
    assert!(initials.iter().any(|t| t == "S"));
    click_el(&mut h, profile);
    assert_eq!(h.state().route, "/profile");
    click_button(&mut h, "Connect apps");
    assert_eq!(h.state().route, "/settings");
    assert_eq!(h.state().location_search_section.as_deref(), Some("mcp"));
}

/// ts: a Bot's state change re-reads only that Bot's row; other changes to a Bot also re-read the list; an unnamed change re-reads all
#[test]
fn a_bots_state_change_rereads_only_that_bots_row_other_changes_to_a_bot_also_reread_the_list_and_an_unnamed_change_rereads_all()
 {
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout()]);
    let m = mount_bots(host.clone());
    let mut h = m.h;
    assert_eq!(host.reads().iter().filter(|r| matches!(r, ReadCall::Summary(_))).count(), 3);
    let read_names = |calls: &[ReadCall]| -> Vec<String> {
        let mut out: Vec<String> = calls
            .iter()
            .filter_map(|r| match r {
                ReadCall::List => Some("list".to_owned()),
                ReadCall::Summary(id) => Some(id.clone()),
            })
            .collect();
        out.sort();
        out
    };
    let before = host.reads().len();
    h.update(|s, _| {
        s.handle_event(BotSidebarEvent::BotsChanged {
            bot_id: Some("bot-2".to_owned()),
            session: Some(BotSessionState::running("s1")),
            deleted: false,
        })
    });
    h.settle();
    let session = read_names(&host.reads()[before..]);
    assert_eq!(session, vec!["bot-2"]);
    h.update(|s, _| s.tick(s.clock_ms + 20));
    assert_eq!(read_names(&host.reads()[before..]), vec!["bot-2"], "one summary read, for that Bot only");

    let before = host.reads().len();
    h.update(|s, _| {
        s.handle_event(BotSidebarEvent::BotsChanged { bot_id: Some("bot-2".to_owned()), session: None, deleted: false })
    });
    h.settle();
    let edited = read_names(&host.reads()[before..]);
    assert_eq!(edited, vec!["bot-2", "list"]);

    let before = host.reads().len();
    h.update(|s, _| s.handle_event(BotSidebarEvent::BotsChanged { bot_id: None, session: None, deleted: false }));
    h.settle();
    let everything = read_names(&host.reads()[before..]);
    assert_eq!(everything, vec!["bot-1", "bot-2", "bot-3", "list"]);
}

/// ts: Shift+F10 on a focused row opens its menu from the keyboard
#[test]
fn shift_f10_on_a_focused_row_opens_its_menu_from_the_keyboard() {
    let m = mount_bots(TestHost::with_bots(vec![planner(), inbox_helper()]));
    let mut h = m.h;
    h.focus(&aiden_feature_bots::bot_sidebar::row_key("bot-2"));
    shift_f10(&mut h);
    assert_eq!(menu_item_labels(&h), vec!["Pin to top", "Pause Bot", "Delete Bot"]);
    click_menu_item(&mut h, "Delete Bot");
    assert!(h.by_role("alertdialog", "Delete Inbox Helper?").is_some());
    assert!(heading_exists(&h, "Delete Inbox Helper?"));
}

fn remove_row(h: &mut Harness<BotSidebarState>, name: &str, bot_id: &str) {
    h.focus(&aiden_feature_bots::bot_sidebar::row_key(bot_id));
    shift_f10(h);
    click_menu_item(h, "Delete Bot");
    assert!(dialog_is_open(h));
    let confirm = button_named(h, "Delete Bot").unwrap();
    click_el(h, confirm);
    assert!(!dialog_is_open(h));
    let _ignored = name;
}

/// ts: deleting a row's Bot leaves focus on the next row, and deleting the last Bot leaves it on Create
#[test]
fn deleting_a_rows_bot_leaves_focus_on_the_next_row_and_deleting_the_last_bot_leaves_it_on_create() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout()]);
    for (id, updated) in [("bot-1", 300), ("bot-2", 200), ("bot-3", 100)] {
        let mut s = summary_of(id);
        s.updated_at = Some(updated);
        host.set_summary(s);
    }
    let m = mount_bots(host);
    let mut h = m.h;
    assert_eq!(row_order(&h), vec!["Planner", "Inbox Helper", "Scout"]);
    remove_row(&mut h, "Inbox Helper", "bot-2");
    assert_eq!(focused_key(&h).as_deref(), Some("bot-row-bot-3"));
    remove_row(&mut h, "Scout", "bot-3");
    // None below: the row above.
    assert_eq!(focused_key(&h).as_deref(), Some("bot-row-bot-1"));
    remove_row(&mut h, "Planner", "bot-1");
    assert_eq!(focused_key(&h).as_deref(), Some(CREATE_BUTTON_KEY));
    assert!(h.state().rows().is_empty());
}

/// ts: deleting a Bot from its own chat leaves nothing behind for it, not even a last-viewed time
#[test]
fn deleting_a_bot_from_its_own_chat_leaves_nothing_behind_for_it_not_even_a_last_viewed_time() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    let m = mount_raw(host, None, "/bots/bot-2/chat");
    let mut h = m.h;
    assert_eq!(bot_chat_route_bot_id(&h.state().route).as_deref(), Some("bot-2"));
    assert_eq!(stored_prefs(&m.storage).last_viewed.get("bot-2"), Some(&NOW));
    h.focus(&aiden_feature_bots::bot_sidebar::more_key("bot-2"));
    h.press("Enter");
    h.settle();
    click_menu_item(&mut h, "Delete Bot");
    assert!(dialog_is_open(&h));
    let confirm = button_named(&h, "Delete Bot").unwrap();
    click_el(&mut h, confirm);
    h.update(|s, _| s.tick(s.clock_ms + 30));
    assert_eq!(h.state().route, "/bots");
    let stored = stored_prefs(&m.storage);
    assert_eq!(stored.last_viewed.get("bot-2"), None, "leaving the deleted Bot's chat does not mark it viewed");
}

/// ts: a refresh that fails keeps the Bots on screen and offers Try again
#[test]
fn a_refresh_that_fails_keeps_the_bots_on_screen_and_offers_try_again() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    let m = mount_bots(host.clone());
    let mut h = m.h;
    assert_eq!(row_order(&h), vec!["Inbox Helper", "Planner"]);
    host.set_list_fail(true);
    h.update(|s, _| s.refresh_bots());
    h.settle();
    assert_eq!(h.all_by_role("alert").len(), 1);
    assert_eq!(row_order(&h), vec!["Inbox Helper", "Planner"], "the Bots already shown stay");
    host.set_list_fail(false);
    let retry = button_named(&h, "Try again").unwrap();
    click_el(&mut h, retry);
    assert!(h.all_by_role("alert").is_empty());
}

/// ts: search ignores accents and case, so cafe finds café
#[test]
fn search_ignores_accents_and_case_so_cafe_finds_cafe() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    let mut s = summary_of("bot-1");
    s.preview = Some("Found two CAFÉS near the river".to_owned());
    host.set_summary(s);
    let m = mount_bots(host);
    let mut h = m.h;
    assert!(row_has_text(&h, "bot-1", "Found two CAFÉS near the river"));
    click_button(&mut h, "Search Bots");
    h.update(|s, _| s.set_query("cafe"));
    h.settle();
    assert_eq!(row_order(&h), vec!["Planner"]);
    assert!(fold_for_search("CAFÉS").contains("cafes"));
}

/// ts: Bots on a paired Mac count: with only those, and with a search only they match, there is no empty state
#[test]
fn bots_on_a_paired_mac_count_with_only_those_and_with_a_search_only_they_match_there_is_no_empty_state() {
    let host = TestHost::new();
    let feed = PeerHostFeed::new(
        "host-b",
        vec![{
            let mut r = feed_row("remote-1", "Reviewer", None);
            r.purpose = Some("Reviews pull requests".to_owned());
            r
        }],
    );
    let caps = ["chat:read", "chat:write", "workspace:read", "bot:read", "bot:write"];
    host.set_remote(remote_data(studio(&[], &caps), feed));
    let m = mount_bots(host.clone());
    let mut h = m.h;
    assert!(button_named(&h, "Reviewer, on Studio").is_some());
    assert!(!all_visible_text(&h).contains("No Bots yet"));

    host.set_bots(vec![planner()]);
    h.update(|s, _| s.refresh_bots());
    h.settle();
    assert!(button_whose_name(&h, |n| n.starts_with("Planner")).is_some());
    click_button(&mut h, "Search Bots");
    h.update(|s, _| s.set_query("pull requests"));
    h.settle();
    assert!(button_named(&h, "Reviewer, on Studio").is_some());
    assert!(!all_visible_text(&h).contains("No matching Bots"));
    h.update(|s, _| s.set_query("zebra"));
    h.settle();
    assert!(all_visible_text(&h).contains("No matching Bots"));
}

fn remote_has_text<S: 'static>(h: &Harness<S>, host_id: &str, bot_id: &str, wanted: &str) -> bool {
    elements_under(h, &aiden_feature_bots::bot_sidebar::remote_row_key(host_id, bot_id))
        .into_iter()
        .any(|e| e.text.as_deref() == Some(wanted))
}

fn remote_has_unread_dot<S: 'static>(h: &Harness<S>, host_id: &str, bot_id: &str) -> bool {
    elements_under(h, &aiden_feature_bots::bot_sidebar::remote_row_key(host_id, bot_id))
        .into_iter()
        .any(|e| e.role == "img" && e.label.as_deref() == Some("Unread"))
}

fn remote_has_bot_avatar<S: 'static>(h: &Harness<S>, host_id: &str, bot_id: &str) -> bool {
    elements_under(h, &aiden_feature_bots::bot_sidebar::remote_row_key(host_id, bot_id))
        .into_iter()
        .any(|e| e.key.as_deref().is_some_and(|k| k == "bot-avatar" || k.ends_with("/bot-avatar")))
}

/// ts: a paired Mac's Bot shows when it is working there, and marks the one whose chat is open
#[test]
fn a_paired_macs_bot_shows_when_it_is_working_there_and_marks_the_one_whose_chat_is_open() {
    let host = TestHost::new();
    let mut r1 = feed_row("remote-1", "Reviewer", Some("running"));
    r1.purpose = Some("Reviews pull requests".to_owned());
    let mut r2 = feed_row("remote-2", "Scout", Some("idle"));
    r2.purpose = Some("Finds flights".to_owned());
    let mut r3 = feed_row("remote-3", "Chief of Staff", Some("running"));
    r3.purpose = Some("You are the chief of staff.".to_owned());
    r3.needs_you = true;
    r3.avatar = Some(PeerFeedBotAvatar {
        semantic: Some(BotAvatar::new(BotAvatarShape::Hex, BotAvatarColor::Rose)),
        asset: None,
    });
    host.set_remote(remote_data(
        studio(&["bot-durable-session-v1"], &all_bot_grants()),
        PeerHostFeed::new("host-b", vec![r1, r2, r3]),
    ));
    let m = mount_raw(host, None, "/host/host-b/bots/remote-2/chat");
    let h = m.h;
    let working = button_named(&h, "Reviewer, on Studio, working").unwrap();
    let _ignored = working;
    assert!(remote_has_text(&h, "host-b", "remote-1", "Thinking…"));
    assert!(button_named(&h, "Scout, on Studio").is_some());
    assert!(current_is_page(&h, &aiden_feature_bots::bot_sidebar::remote_row_key("host-b", "remote-2")));
    assert!(!current_is_page(&h, &aiden_feature_bots::bot_sidebar::remote_row_key("host-b", "remote-1")));
    // A Bot's description is never shown as its line.
    let text = all_visible_text(&h);
    assert!(!text.contains("Reviews pull requests"));
    assert!(!text.contains("Finds flights"));

    assert!(button_named(&h, "Chief of Staff, on Studio, needs you").is_some());
    assert!(remote_has_text(&h, "host-b", "remote-3", "Needs you"));
    assert!(remote_has_text(&h, "host-b", "remote-3", "Waiting for you"));
    assert!(!remote_has_text(&h, "host-b", "remote-3", "Thinking…"));
    assert!(remote_has_bot_avatar(&h, "host-b", "remote-3"), "the Bot's own avatar, not a stock icon");
    assert!(!remote_has_bot_avatar(&h, "host-b", "remote-1"), "a row with no avatar keeps the stock icon");
}

fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    let hour = rem / 3_600_000;
    let minute = (rem % 3_600_000) / 60_000;
    let second = (rem % 60_000) / 1000;
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.000Z")
}

fn remote_feed_with_photo(last_reply_at: i64, revision: &str) -> PeerHostFeed {
    let mut row = feed_row("remote-1", "Scout", Some("idle"));
    row.purpose = Some("You find flights.".to_owned());
    row.avatar = Some(PeerFeedBotAvatar {
        semantic: Some(BotAvatar::new(BotAvatarShape::Orb, BotAvatarColor::Rose)),
        asset: Some(RemoteBotPhotoAsset { asset_revision: revision.to_owned(), byte_size: 4 }),
    });
    row.summarized = true;
    row.last_reply_at = Some(iso_from_ms(last_reply_at));
    row.preview = Some("Flights to Lisbon\nare cheaper on Tuesday".to_owned());
    PeerHostFeed::new("host-b", vec![row])
}

/// ts: a paired Mac's Bot shows its last message and photo, and only a reply after it was first listed shows a dot
#[test]
fn a_paired_macs_bot_shows_its_last_message_and_photo_and_only_a_reply_after_it_was_first_listed_shows_a_dot() {
    let host = TestHost::new();
    let revision = format!("avatar_revision_{}", "a".repeat(32));
    let host_time = NOW + 86_400_000;
    host.set_remote(remote_data(
        studio(&["bot-durable-session-v1"], &all_bot_grants()),
        remote_feed_with_photo(host_time, &revision),
    ));
    host.set_remote_photo(vec![1, 2, 3, 4]);
    let m = mount_raw(host.clone(), None, "/bots");
    let mut h = m.h;
    // The reply already there when this Mac first lists the Bot starts read.
    let row = button_named(&h, "Scout, on Studio").unwrap();
    let _ignored = row;
    assert!(remote_has_text(&h, "host-b", "remote-1", "Flights to Lisbon are cheaper on Tuesday"));
    assert!(!remote_has_unread_dot(&h, "host-b", "remote-1"));
    let row_marker = remote_row_marker(&h, "host-b", "remote-1");
    assert_eq!(row_marker.description.as_deref(), Some("Flights to Lisbon are cheaper on Tuesday"));
    assert_eq!(row_marker.photo_src.as_deref(), Some("data:image/png;base64,AQIDBA=="));
    let photo_marker: RemotePhotoMarker =
        marker(&h, &aiden_feature_bots::bot_sidebar::remote_row_key("host-b", "remote-1"))
            .expect("remote photo element");
    assert_eq!(photo_marker.src, "data:image/png;base64,AQIDBA==");
    assert_eq!(
        host.data.borrow().photo_calls,
        vec![PhotoCall { host_id: "host-b".to_owned(), resource_id: "remote-1".to_owned(), item_id: revision.clone() }]
    );

    // The next reply is new.
    h.update(|s, _| s.set_remote_feed(remote_feed_with_photo(host_time + 60_000, &revision)));
    h.settle();
    assert!(button_named(&h, "Scout, on Studio, unread").is_some());
    assert!(remote_has_unread_dot(&h, "host-b", "remote-1"));
    // The open Bot shows no dot, but choosing it is not seeing the reply: only its chat showing it is.
    h.update(|s, _| s.navigate_to("/host/host-b/bots/remote-1/chat"));
    h.settle();
    assert!(button_named(&h, "Scout, on Studio").is_some());
    h.update(|s, _| s.navigate_to("/bots"));
    h.settle();
    assert!(button_named(&h, "Scout, on Studio, unread").is_some());
    assert_eq!(host.data.borrow().photo_calls.len(), 1, "the same photo is read once");
}

/// ts: a paired Mac whose Bot had no message when first listed shows a dot for that Bot's first reply
#[test]
fn a_paired_mac_whose_bot_had_no_message_when_first_listed_shows_a_dot_for_that_bots_first_reply() {
    let host = TestHost::new();
    let mut scout_row = feed_row("remote-1", "Scout", Some("idle"));
    scout_row.purpose = Some(String::new());
    scout_row.avatar = Some(PeerFeedBotAvatar {
        semantic: Some(BotAvatar::new(BotAvatarShape::Orb, BotAvatarColor::Rose)),
        asset: None,
    });
    scout_row.summarized = true;
    host.set_remote(remote_data(
        studio(&["bot-durable-session-v1"], &all_bot_grants()),
        PeerHostFeed::new("host-b", vec![scout_row.clone()]),
    ));
    let m = mount_bots(host);
    let mut h = m.h;
    assert!(button_named(&h, "Scout, on Studio").is_some());
    let mut next = scout_row;
    next.summarized = true;
    next.last_reply_at = Some(iso_from_ms(NOW - 86_400_000));
    next.preview = Some("Found three flights".to_owned());
    h.update(|s, _| s.set_remote_feed(PeerHostFeed::new("host-b", vec![next])));
    h.settle();
    assert!(button_named(&h, "Scout, on Studio, unread").is_some());
    assert!(remote_has_unread_dot(&h, "host-b", "remote-1"));
}

/// ts: a paired Mac first listed during a search counts every Bot's reply, also the ones the search hides
#[test]
fn a_paired_mac_first_listed_during_a_search_counts_every_bots_reply_also_the_ones_the_search_hides() {
    let host = TestHost::new();
    host.set_remote(remote_data(
        studio(&["bot-durable-session-v1"], &all_bot_grants()),
        PeerHostFeed::new("host-b", vec![]),
    ));
    let at = |offset: i64| NOW - 86_400_000 + offset;
    let bot = |id: &str, name: &str, reply: i64| {
        let mut r = feed_row(id, name, Some("idle"));
        r.purpose = Some(String::new());
        r.avatar = Some(PeerFeedBotAvatar {
            semantic: Some(BotAvatar::new(BotAvatarShape::Orb, BotAvatarColor::Rose)),
            asset: None,
        });
        r.summarized = true;
        r.last_reply_at = Some(iso_from_ms(reply));
        r.preview = Some(format!("{name} replied"));
        r
    };
    let m = mount_bots(host);
    let mut h = m.h;
    click_button(&mut h, "Search Bots");
    h.update(|s, _| s.set_query("scout"));
    h.settle();
    // The host's Bots arrive while the search shows only Scout; Planner replied later.
    h.update(|s, _| {
        s.set_remote_feed(PeerHostFeed::new(
            "host-b",
            vec![bot("remote-1", "Scout", at(0)), bot("remote-2", "Planner", at(60_000))],
        ));
    });
    h.settle();
    assert!(button_named(&h, "Scout, on Studio").is_some());
    assert!(button_named(&h, "Planner, on Studio").is_none());
    h.update(|s, _| s.set_query(""));
    h.settle();
    let planner_row = button_named(&h, "Planner, on Studio").expect("Planner's reply was already there");
    assert_eq!(planner_row.name(), Some("Planner, on Studio"));
    assert!(!remote_has_unread_dot(&h, "host-b", "remote-2"));
}

/// ts: on a Bots page, a paired Mac's Bots keep up with what that Mac sends
#[test]
fn on_a_bots_page_a_paired_macs_bots_keep_up_with_what_that_mac_sends() {
    let host = TestHost::new();
    host.set_remote(remote_data(
        studio(&["bot-durable-session-v1", "host-events-v1"], &all_bot_grants()),
        PeerHostFeed::new("host-b", vec![feed_row("remote-1", "Chief of Staff", Some("idle"))]),
    ));
    let m = mount_bots(host);
    let mut h = m.h;
    assert!(button_named(&h, "Chief of Staff, on Studio").is_some());
    h.update(|s, _| {
        s.handle_event(BotSidebarEvent::RemoteHostFeed(RemoteHostFeedMessage {
            host_id: "host-b".to_owned(),
            epoch: Some("e1".to_owned()),
            sequence: 2,
            change: PeerHostFeedChange::BotUpsert({
                let mut row = feed_row("remote-1", "Chief of Staff", Some("running"));
                row.needs_you = true;
                row
            }),
        }));
    });
    h.settle();
    assert!(button_named(&h, "Chief of Staff, on Studio, needs you").is_some());
    assert!(remote_has_text(&h, "host-b", "remote-1", "Waiting for you"));
}

fn legacy_slow_host() -> TestHost {
    let host = TestHost::new();
    let caps = ["chat:read", "chat:write", "bot:read", "bot:write"];
    host.set_remote(remote_data(
        studio(&[], &caps),
        PeerHostFeed::new(
            "host-b",
            vec![feed_row("slow", "Slow", Some("idle")), feed_row("quick", "Quick", Some("idle"))],
        ),
    ));
    host.set_remote_open_pending_bot(Some("slow"), true);
    host
}

/// ts: while one paired Mac's Bot chat opens, picking another opens that one instead
#[test]
fn while_one_paired_macs_bot_chat_opens_picking_another_opens_that_one_instead() {
    let host = legacy_slow_host();
    let m = mount_bots(host.clone());
    let mut h = m.h;
    click_button(&mut h, "Slow, on Studio");
    assert!(is_busy(&h, &aiden_feature_bots::bot_sidebar::remote_row_key("host-b", "slow")));
    click_button(&mut h, "Quick, on Studio");
    assert_eq!(h.state().route, "/host/host-b/chat/chat-quick");
    let request_id = host.data.borrow().pending_remote_opens[0].0;
    h.update(|s, _| s.complete_remote_open(request_id, Ok("chat-slow".to_owned())));
    h.settle();
    assert_eq!(h.state().route, "/host/host-b/chat/chat-quick", "the earlier open does not take over");
}

/// ts: picking a paired Mac's Bot again while its chat opens still opens it
#[test]
fn picking_a_paired_macs_bot_again_while_its_chat_opens_still_opens_it() {
    let host = legacy_slow_host();
    let m = mount_bots(host.clone());
    let mut h = m.h;
    click_button(&mut h, "Slow, on Studio");
    assert!(is_busy(&h, &aiden_feature_bots::bot_sidebar::remote_row_key("host-b", "slow")));
    click_button(&mut h, "Slow, on Studio");
    assert_eq!(host.data.borrow().remote_open_calls.len(), 1);
    let request_id = host.data.borrow().pending_remote_opens[0].0;
    h.update(|s, _| s.complete_remote_open(request_id, Ok("chat-slow".to_owned())));
    h.settle();
    assert_eq!(h.state().route, "/host/host-b/chat/chat-slow");
}

/// ts: Cancel in a row's Delete puts focus back on that row
#[test]
fn cancel_in_a_rows_delete_puts_focus_back_on_that_row() {
    let m = mount_bots(TestHost::with_bots(vec![planner(), inbox_helper(), scout()]));
    let mut h = m.h;
    h.focus(&aiden_feature_bots::bot_sidebar::row_key("bot-2"));
    shift_f10(&mut h);
    click_menu_item(&mut h, "Delete Bot");
    assert!(dialog_is_open(&h));
    click_button(&mut h, "Cancel");
    assert!(!dialog_is_open(&h));
    assert_eq!(focused_key(&h).as_deref(), Some("bot-row-bot-2"));
}

/// ts: the Menu key on a focused row opens that row's menu
#[test]
fn the_menu_key_on_a_focused_row_opens_that_rows_menu() {
    let m = mount_raw(TestHost::with_bots(vec![planner(), inbox_helper()]), None, "/bots");
    let mut h = m.h;
    h.focus(&aiden_feature_bots::bot_sidebar::row_key("bot-1"));
    send_key(&mut h, Key::ContextMenu, Mods::default());
    click_menu_item(&mut h, "Pin to top");
    assert_eq!(stored_prefs(&m.storage).pinned_bot_id.as_deref(), Some("bot-1"));
}

/// ts: deleting the pinned Bot leaves focus on the row below it on screen, not the next by activity
#[test]
fn deleting_the_pinned_bot_leaves_focus_on_the_row_below_it_on_screen_not_the_next_by_activity() {
    let raw = prefs(1, Some("bot-3"), &[], &[]);
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout()]);
    for (id, updated) in [("bot-1", 300), ("bot-2", 200), ("bot-3", 100)] {
        let mut s = summary_of(id);
        s.updated_at = Some(updated);
        host.set_summary(s);
    }
    let m = mount_raw(host, Some(&raw), "/bots");
    let mut h = m.h;
    let hero = h.by_role("region", "Pinned Bot").unwrap();
    let _ignored = hero;
    assert_eq!(row_order(&h), vec!["Planner", "Inbox Helper"]);
    // Scout is pinned, so on screen it sits above Planner, though its activity is the oldest.
    let hero_row = button_whose_name(&h, |n| n.starts_with("Scout")).unwrap();
    h.focus(hero_row.key());
    shift_f10(&mut h);
    click_menu_item(&mut h, "Delete Bot");
    click_button(&mut h, "Delete Bot");
    assert!(!dialog_is_open(&h));
    assert_eq!(focused_key(&h).as_deref(), Some("bot-row-bot-1"));
}

/// ts: the pinned Bot says when it is working, as the rows do
#[test]
fn the_pinned_bot_says_when_it_is_working_as_the_rows_do() {
    let raw = prefs(1, Some("bot-1"), &[], &[]);
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    host.set_summary(BotLiveSummary { state: BotSessionState::running("s1"), ..summary_of("bot-1") });
    let m = mount_raw(host, Some(&raw), "/bots");
    let h = m.h;
    let hero_row = button_whose_name(&h, |n| n.starts_with("Planner")).unwrap();
    assert_eq!(hero_row.info.description.as_deref(), Some("Thinking…"));
}

/// ts: opening another Bot redraws only the two rows whose selection changed
#[test]
fn opening_another_bot_redraws_only_the_two_rows_whose_selection_changed() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout(), moss()]);
    for (id, updated) in [("bot-1", 400), ("bot-2", 300), ("bot-3", 200), ("bot-4", 100)] {
        let mut s = summary_of(id);
        s.updated_at = Some(updated);
        host.set_summary(s);
    }
    let m = mount_raw(host, None, "/bots/bot-1/chat");
    let mut h = m.h;
    assert_eq!(row_order(&h), vec!["Planner", "Inbox Helper", "Scout", "Moss"]);
    assert_eq!(bot_chat_route_bot_id(&h.state().route).as_deref(), Some("bot-1"));
    let before = h.state().row_props("bot-1").unwrap();
    let before_inbox = h.state().row_props("bot-2").unwrap();
    let before_scout = h.state().row_props("bot-3").unwrap();
    let before_moss = h.state().row_props("bot-4").unwrap();
    let before_all = vec![before, before_inbox, before_scout, before_moss];
    h.update(|s, _| s.open_bot("bot-3"));
    h.settle();
    assert_eq!(h.state().route, "/bots/bot-3/chat");
    let mut changed = Vec::new();
    for (id, old) in ["bot-1", "bot-2", "bot-3", "bot-4"].iter().zip(before_all.iter()) {
        let new = h.state().row_props(id).unwrap();
        if !same_row_props(old, &new) {
            changed.push((*id).to_owned());
        }
    }
    assert_eq!(changed, vec!["bot-1", "bot-3"], "Planner and Scout, not every row");
}

/// ts: the chat keys work for Bots too: ⌘1–9 open the Bot on that row, ⇧⌘[ and ⇧⌘] the one above or below
#[test]
fn the_chat_keys_work_for_bots_too_cmd_1_9_open_the_bot_on_that_row_and_shift_cmd_brackets_the_one_above_or_below() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout()]);
    for (id, updated) in [("bot-1", 100), ("bot-2", 300), ("bot-3", 200)] {
        let mut s = summary_of(id);
        s.updated_at = Some(updated);
        host.set_summary(s);
    }
    let m = mount_bots(host);
    let mut h = m.h;
    assert_eq!(row_order(&h), vec!["Inbox Helper", "Scout", "Planner"]);
    let run = |h: &mut Harness<BotSidebarState>, id: &str| -> bool {
        let mut ran = false;
        h.update(|s, _| ran = s.run_command(id));
        h.settle();
        ran
    };
    assert!(run(&mut h, "chat.jump.3"));
    assert_eq!(h.state().route, "/bots/bot-1/chat");
    assert!(run(&mut h, "chat.previous"));
    assert_eq!(h.state().route, "/bots/bot-3/chat");
    assert!(run(&mut h, "chat.previous"));
    assert_eq!(h.state().route, "/bots/bot-2/chat");
    assert!(run(&mut h, "chat.next"));
    assert_eq!(h.state().route, "/bots/bot-3/chat");
    assert!(!run(&mut h, "chat.jump.4"), "no fourth Bot, so nothing to open");
    // The key chord mapping is the same command set.
    assert_eq!(
        bot_sidebar_chat_command(&KeyEvent { key: Key::Command('3'), mods: Mods { cmd: true, ..Mods::default() } })
            .as_deref(),
        Some("chat.jump.3")
    );
    assert_eq!(
        bot_sidebar_chat_command(&KeyEvent {
            key: Key::Command('['),
            mods: Mods { cmd: true, shift: true, ..Mods::default() }
        })
        .as_deref(),
        Some("chat.previous")
    );
    assert_eq!(
        bot_sidebar_chat_command(&KeyEvent {
            key: Key::Command(']'),
            mods: Mods { cmd: true, shift: true, ..Mods::default() }
        })
        .as_deref(),
        Some("chat.next")
    );
    assert_eq!(command_chat_shortcut_number("3", &Mods { cmd: true, ..Mods::default() }), Some(3));
}

/// ts: the Bot list is one Tab stop on the open Bot, and ↓ and Home move between rows
#[test]
fn the_bot_list_is_one_tab_stop_on_the_open_bot_and_down_and_home_move_between_rows() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper(), scout()]);
    for (id, updated) in [("bot-1", 100), ("bot-2", 300), ("bot-3", 200)] {
        let mut s = summary_of(id);
        s.updated_at = Some(updated);
        host.set_summary(s);
    }
    let m = mount_raw(host, None, "/bots/bot-3/chat");
    let mut h = m.h;
    assert!(current_is_page(&h, &aiden_feature_bots::bot_sidebar::row_key("bot-3")));
    assert_eq!(h.state().row_tab_stops(), vec!["Scout"]);
    h.focus(&aiden_feature_bots::bot_sidebar::row_key("bot-3"));
    send_key(&mut h, Key::Down, Mods::default());
    assert_eq!(focused_key(&h).as_deref(), Some("bot-row-bot-1"));
    send_key(&mut h, Key::Home, Mods::default());
    assert_eq!(focused_key(&h).as_deref(), Some("bot-row-bot-2"));
}

/// ts: a bubbled Bot's row says Bubble, and the row menus bring it back, or bubble a recent one again
#[test]
fn a_bubbled_bots_row_says_bubble_and_the_row_menus_bring_it_back_or_bubble_a_recent_one_again() {
    let host = TestHost::with_bots(vec![planner(), inbox_helper()]);
    host.set_bubbles(bubble_state(BotBubbleHost::Overlay, &["bot-1"], &["bot-2"]));
    host.set_bring_back_state(bubble_state(BotBubbleHost::Overlay, &[], &["bot-1", "bot-2"]));
    host.set_bubble_result_state(bubble_state(BotBubbleHost::Overlay, &["bot-2"], &["bot-1"]));
    let m = mount_bots(host.clone());
    let mut h = m.h;
    assert!(row_has_text(&h, "bot-1", "Bubble"));
    assert!(!row_has_text(&h, "bot-2", "Bubble"));

    h.context_click(&aiden_feature_bots::bot_sidebar::row_key("bot-1"));
    h.settle();
    assert_eq!(
        menu_item_labels(&h),
        vec!["Pin to top", "Pause Bot", "Open bubble", "Bring back to window", "Delete Bot"]
    );
    send_key(&mut h, Key::Escape, Mods::default());

    h.focus(&aiden_feature_bots::bot_sidebar::more_key("bot-1"));
    h.press("Enter");
    h.settle();
    click_menu_item(&mut h, "Bring back to window");
    assert_eq!(host.data.borrow().bring_back_calls, vec!["bot-1"]);
    assert!(!row_has_text(&h, "bot-1", "Bubble"));

    h.focus(&aiden_feature_bots::bot_sidebar::more_key("bot-2"));
    h.press("Enter");
    h.settle();
    click_menu_item(&mut h, "Bubble again");
    assert_eq!(host.data.borrow().bubble_calls, vec![("bot-2".to_owned(), None)]);
    assert!(row_has_text(&h, "bot-2", "Bubble"));
}

#[test]
fn bot_sidebar_secret_service_load_error_shows_safe_guidance_without_try_again() {
    use aiden_shared::bots::secret_service_errors::{BOTS_LOAD_GENERIC_DETAIL, SECRET_SERVICE_LOCKED_GUIDANCE};

    let host = TestHost::new();
    host.set_list_fail(true);
    host.data.borrow_mut().list_error = SECRET_SERVICE_LOCKED_GUIDANCE.to_owned();
    let m = mount_bots(host);
    let text = m.h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ");
    assert!(text.contains(SECRET_SERVICE_LOCKED_GUIDANCE), "expected Secret Service guidance in {text:?}");
    assert!(m.h.by_key(aiden_feature_bots::bot_sidebar::RETRY_KEY).is_none(), "Try again should be hidden");

    let host2 = TestHost::new();
    host2.set_list_fail(true);
    host2.data.borrow_mut().list_error = "raw unix:path=/run/user/1000/bus".to_owned();
    let m2 = mount_bots(host2);
    let text2 = m2.h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ");
    assert!(text2.contains(BOTS_LOAD_GENERIC_DETAIL), "expected generic error copy in {text2:?}");
    assert!(!text2.contains("/run/user/1000/bus"));
    assert!(
        m2.h.by_key(aiden_feature_bots::bot_sidebar::RETRY_KEY).is_some(),
        "Try again should show for generic error"
    );
}

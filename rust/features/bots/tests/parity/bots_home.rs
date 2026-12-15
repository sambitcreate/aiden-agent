//! port-of: renderer/main/bots/bots-home.test.tsx

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_feature_bots::Look;
use aiden_feature_bots::bots_home::{
    BotConnectionSetupHost, BotConnectionSetupHostHost, BotLiveSummary, BotsHomeHost, BotsHomeMachine, McpPresetState,
    McpPresetSummary, McpServerSummary, SUMMARIES_GRACE_MS, bots_home_view, connection_setup_view,
};
use aiden_feature_bots::bots_view::{BotDefinition, BotQueryCache, Completion, DEFAULT_BOT_AVATAR};
use aiden_feature_bots::sidebar_preferences::{
    BotSidebarPreferences, parse_bot_sidebar_preferences, serialize_bot_sidebar_preferences,
};
use aiden_rune_test::Harness;
use rune::{Cx, El};
use serde_json::json;

fn bot_fixture(id: &str, name: &str) -> BotDefinition {
    BotDefinition {
        id: id.to_owned(),
        revision: "rev-1".to_owned(),
        name: name.to_owned(),
        description: "Plans trips".to_owned(),
        instructions: "Plan trips.".to_owned(),
        avatar: DEFAULT_BOT_AVATAR,
        created_at: 1,
        updated_at: 1,
    }
}

fn planner() -> BotDefinition {
    bot_fixture("bot-1", "Planner")
}

fn inbox() -> BotDefinition {
    bot_fixture("bot-2", "Inbox")
}

fn with_updated_at(mut bot: BotDefinition, updated_at: i64) -> BotDefinition {
    bot.updated_at = updated_at;
    bot
}

type ListHandler = Rc<dyn Fn(Completion<Result<Vec<BotDefinition>, String>>)>;
type SummaryHandler = Rc<dyn Fn(&str, Completion<Option<BotLiveSummary>>)>;
type BotGetHandler = Rc<dyn Fn(&str, Completion<Option<BotDefinition>>)>;

#[derive(Clone)]
struct TestHost {
    list_handler: ListHandler,
    summary_handler: SummaryHandler,
    bot_get_handler: BotGetHandler,
}

impl TestHost {
    fn new(list_handler: ListHandler, summary_handler: SummaryHandler, bot_get_handler: BotGetHandler) -> Self {
        Self { list_handler, summary_handler, bot_get_handler }
    }
}

impl BotsHomeHost for TestHost {
    fn bots_list(&mut self, done: Completion<Result<Vec<BotDefinition>, String>>) {
        (self.list_handler)(done);
    }

    fn live_summary(&mut self, bot_id: &str, done: Completion<Option<BotLiveSummary>>) {
        (self.summary_handler)(bot_id, done);
    }

    fn bot_get(&mut self, bot_id: &str, done: Completion<Option<BotDefinition>>) {
        (self.bot_get_handler)(bot_id, done);
    }
}

fn immediate_idle_summary() -> SummaryHandler {
    Rc::new(|bot_id, done| done.complete(Some(BotLiveSummary::idle(bot_id, None))))
}

fn two_bots(updated_at: BTreeMap<String, i64>) -> TestHost {
    let planner = planner();
    let inbox = inbox();
    TestHost::new(
        Rc::new({
            let planner = planner.clone();
            let inbox = inbox.clone();
            move |done| done.complete(Ok(vec![planner.clone(), inbox.clone()]))
        }),
        Rc::new(move |bot_id, done| {
            let at = updated_at.get(bot_id).copied();
            done.complete(Some(BotLiveSummary::idle(bot_id, at)));
        }),
        Rc::new(move |bot_id, done| {
            let found = [&planner, &inbox].into_iter().find(|bot| bot.id == bot_id).cloned();
            done.complete(found);
        }),
    )
}

fn hanging_summary_host() -> TestHost {
    let planner = with_updated_at(planner(), 100);
    let inbox = with_updated_at(inbox(), 900);
    let planner_for_list = planner.clone();
    let inbox_for_list = inbox.clone();
    TestHost::new(
        Rc::new(move |done| done.complete(Ok(vec![planner_for_list.clone(), inbox_for_list.clone()]))),
        Rc::new(|_bot_id, _done| {}),
        Rc::new(move |bot_id, done| {
            let found = [&planner, &inbox].into_iter().find(|bot| bot.id == bot_id).cloned();
            done.complete(found);
        }),
    )
}

type DeferredSummaries = Rc<RefCell<Vec<(String, Completion<Option<BotLiveSummary>>)>>>;

fn deferred_summary_host() -> (TestHost, DeferredSummaries) {
    let planner = with_updated_at(planner(), 100);
    let inbox = with_updated_at(inbox(), 900);
    let planner_for_list = planner.clone();
    let inbox_for_list = inbox.clone();
    let slots: DeferredSummaries = Rc::new(RefCell::new(Vec::new()));
    let host = TestHost::new(
        Rc::new(move |done| done.complete(Ok(vec![planner_for_list.clone(), inbox_for_list.clone()]))),
        Rc::new({
            let slots = Rc::clone(&slots);
            move |bot_id, done| slots.borrow_mut().push((bot_id.to_owned(), done))
        }),
        Rc::new(move |bot_id, done| {
            let found = [&planner, &inbox].into_iter().find(|bot| bot.id == bot_id).cloned();
            done.complete(found);
        }),
    );
    (host, slots)
}

fn fresh_preferences() -> BotSidebarPreferences {
    parse_bot_sidebar_preferences(None, 1_000)
}

fn stored_preferences(raw: &str, now: i64) -> BotSidebarPreferences {
    parse_bot_sidebar_preferences(Some(raw), now)
}

fn last_viewed_preferences(bot_id: &str, at: i64) -> BotSidebarPreferences {
    let raw = serialize_bot_sidebar_preferences(&BotSidebarPreferences {
        since: 1,
        pinned_bot_id: None,
        last_viewed: [(bot_id.to_owned(), at)].into_iter().collect(),
        ..Default::default()
    });
    stored_preferences(&raw, at.max(1))
}

fn view(machine: &BotsHomeMachine<TestHost>, _cx: &mut Cx<BotsHomeMachine<TestHost>>) -> El {
    let look = Look::fallback(false);
    bots_home_view(machine, &look)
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

fn has_text<S: 'static>(h: &Harness<S>, needle: &str) -> bool {
    all_text(h).contains(needle)
}

/// ts: /bots opens the chat of the Bot the person last looked at
#[test]
fn bots_opens_the_chat_of_the_bot_the_person_last_looked_at() {
    let preferences = last_viewed_preferences("bot-2", 50);
    let host = two_bots(BTreeMap::from([("bot-1".to_owned(), 900), ("bot-2".to_owned(), 100)]));
    let mut machine = BotsHomeMachine::new(host, "/bots", preferences, 1_000, None);
    machine.mount();
    assert_eq!(machine.pathname(), "/bots/bot-2/chat");
    let h = Harness::mount(machine, view, (800.0, 600.0), false);
    assert!(h.by_role("heading", "Meet your first Bot").is_none());
}

/// ts: with nothing viewed yet, or the last one deleted, /bots opens the Bot with the newest activity
#[test]
fn with_nothing_viewed_yet_or_the_last_one_deleted_bots_opens_the_bot_with_the_newest_activity() {
    let first_host = two_bots(BTreeMap::from([("bot-1".to_owned(), 100), ("bot-2".to_owned(), 900)]));
    let mut first = BotsHomeMachine::new(first_host, "/bots", fresh_preferences(), 1_000, None);
    first.mount();
    assert_eq!(first.pathname(), "/bots/bot-2/chat");

    let second_host = two_bots(BTreeMap::from([("bot-1".to_owned(), 900), ("bot-2".to_owned(), 100)]));
    let preferences = last_viewed_preferences("bot-gone", 999);
    let mut second = BotsHomeMachine::new(second_host, "/bots", preferences, 1_000, None);
    second.mount();
    assert_eq!(second.pathname(), "/bots/bot-1/chat");
}

/// ts: /bots replaces its own entry, so Back does not return to it
#[test]
fn bots_replaces_its_own_entry_so_back_does_not_return_to_it() {
    let host = two_bots(BTreeMap::from([("bot-1".to_owned(), 100), ("bot-2".to_owned(), 900)]));
    let mut machine = BotsHomeMachine::new(host, "/bots", fresh_preferences(), 1_000, None);
    machine.mount();
    assert_eq!(machine.pathname(), "/bots/bot-2/chat");
    assert_eq!(machine.history_len(), 1);
}

/// ts: a summary that never answers does not leave /bots blank: it shows a skeleton, then opens the Bot updated last
#[test]
fn a_summary_that_never_answers_does_not_leave_bots_blank_it_shows_a_skeleton_then_opens_the_bot_updated_last() {
    let host = hanging_summary_host();
    let mut machine = BotsHomeMachine::new(host, "/bots", fresh_preferences(), 1_000, None);
    machine.mount();
    let mut h = Harness::mount(machine, view, (800.0, 600.0), false);
    assert!(h.by_role("status", "Opening your Bot").is_some());
    assert_eq!(h.state().pathname(), "/bots");
    h.update(|machine, _| machine.tick(1_000 + SUMMARIES_GRACE_MS));
    assert_eq!(h.state().pathname(), "/bots/bot-2/chat");
}

/// ts: leaving /bots before the summaries' grace runs out leaves no timer behind and goes nowhere
#[test]
fn leaving_bots_before_the_summaries_grace_runs_out_leaves_no_timer_behind_and_goes_nowhere() {
    let host = hanging_summary_host();
    let mut machine = BotsHomeMachine::new(host, "/bots", fresh_preferences(), 1_000, None);
    machine.mount();
    let mut h = Harness::mount(machine, view, (800.0, 600.0), false);
    assert!(h.by_role("status", "Opening your Bot").is_some());
    assert_eq!(h.state().pending_grace_timers(), 1, "waiting for the summaries");
    h.update(|machine, _| machine.unmount());
    assert_eq!(h.state().pending_grace_timers(), 0, "nothing is left to fire and navigate");
    assert_eq!(h.state().fired_grace_timers(), 0);
    assert_eq!(h.state().pathname(), "/bots");
    h.update(|machine, _| machine.tick(1_000 + SUMMARIES_GRACE_MS * 4));
    assert_eq!(h.state().fired_grace_timers(), 0);
    assert_eq!(h.state().pathname(), "/bots");
}

/// ts: summaries that settle inside the grace cancel it, and their order picks the Bot
#[test]
fn summaries_that_settle_inside_the_grace_cancel_it_and_their_order_picks_the_bot() {
    let (host, slots) = deferred_summary_host();
    let mut machine = BotsHomeMachine::new(host, "/bots", fresh_preferences(), 1_000, None);
    machine.mount();
    let mut h = Harness::mount(machine, view, (800.0, 600.0), false);
    assert!(h.by_role("status", "Opening your Bot").is_some());
    assert_eq!(h.state().pending_grace_timers(), 1);
    let pending: Vec<(String, Completion<Option<BotLiveSummary>>)> = slots.borrow_mut().drain(..).collect();
    for (bot_id, done) in pending {
        let updated_at = if bot_id == "bot-1" { 5_000 } else { 1_000 };
        done.complete(Some(BotLiveSummary::idle(bot_id, Some(updated_at))));
    }
    h.update(|machine, _| machine.pump());
    assert_eq!(h.state().pathname(), "/bots/bot-1/chat");
    assert_eq!(h.state().pending_grace_timers(), 0, "the grace timer was cleared, so it never fires");
    assert_eq!(h.state().fired_grace_timers(), 0);
}

/// ts: an open create flow keeps /bots in place even when the list becomes non-empty underneath it
#[test]
fn an_open_create_flow_keeps_bots_in_place_even_when_the_list_becomes_non_empty_underneath_it() {
    let bots: Rc<RefCell<Vec<BotDefinition>>> = Rc::new(RefCell::new(Vec::new()));
    let planner = planner();
    let planner_for_get = planner.clone();
    let host = TestHost::new(
        Rc::new({
            let bots = Rc::clone(&bots);
            move |done| done.complete(Ok(bots.borrow().clone()))
        }),
        immediate_idle_summary(),
        Rc::new(move |_bot_id, done| done.complete(Some(planner_for_get.clone()))),
    );
    let mut machine = BotsHomeMachine::new(host, "/bots", fresh_preferences(), 1_000, None);
    machine.mount();
    let mut h = Harness::mount(machine, view, (800.0, 600.0), false);
    let new_bot = h.by_role("button", "New bot").expect("New bot button");
    h.click_node(&new_bot);
    assert!(h.by_role("dialog", "New bot").is_some());
    // Another window (or a phone) adds a Bot while the dialog is open.
    bots.borrow_mut().push(planner);
    h.update(|machine, _| machine.invalidate_bots_queries());
    h.update(|machine, _| machine.tick(1_050));
    assert_eq!(h.state().pathname(), "/bots");
    assert!(h.by_role("dialog", "New bot").is_some());
}

/// ts: a stale cached Bots list does not navigate until the refetch settles
#[test]
fn a_stale_cached_bots_list_does_not_navigate_until_the_refetch_settles() {
    let list_slot = Rc::new(RefCell::new(None::<Completion<Result<Vec<BotDefinition>, String>>>));
    let planner = planner();
    let inbox = inbox();
    let planner_for_get = planner.clone();
    let inbox_for_get = inbox.clone();
    let host = TestHost::new(
        Rc::new({
            let list_slot = Rc::clone(&list_slot);
            move |done| *list_slot.borrow_mut() = Some(done)
        }),
        immediate_idle_summary(),
        Rc::new(move |bot_id, done| {
            let found = [&planner_for_get, &inbox_for_get].into_iter().find(|bot| bot.id == bot_id).cloned();
            done.complete(found);
        }),
    );
    let mut cache = BotQueryCache::new();
    cache.set_bots_list(&["bots", "active"], vec![inbox], 1_000);
    let mut machine = BotsHomeMachine::with_cache(host, "/bots", fresh_preferences(), cache, 1_000, Some(0));
    machine.mount();
    let mut h = Harness::mount(machine, view, (800.0, 600.0), false);
    h.update(|machine, _| machine.tick(1_100));
    assert_eq!(h.state().pathname(), "/bots");
    let done = list_slot.borrow_mut().take().expect("the list refetch is waiting");
    done.complete(Ok(vec![planner]));
    h.update(|machine, _| machine.pump());
    assert_eq!(h.state().pathname(), "/bots/bot-1/chat");
}

/// ts: /bots with no Bots stays put and points at New bot and Templates
#[test]
fn bots_with_no_bots_stays_put_and_points_at_new_bot_and_templates() {
    let host = TestHost::new(
        Rc::new(|done| done.complete(Ok(Vec::new()))),
        immediate_idle_summary(),
        Rc::new(|_bot_id, done| done.complete(None)),
    );
    let mut machine = BotsHomeMachine::new(host, "/bots", fresh_preferences(), 1_000, None);
    machine.mount();
    let h = Harness::mount(machine, view, (800.0, 600.0), false);
    assert!(has_text(&h, "No Bots yet"));
    assert!(h.by_role("button", "New bot").is_some());
    assert!(h.by_role("button", "Templates").is_some());
    assert!(h.all_by_role("list").iter().all(|node| node.name() != Some("Starter Bots")));
    assert_eq!(h.state().pathname(), "/bots");
}

/// ts: /bots does not open a Bot while the list is still loading, and says so
#[test]
fn bots_does_not_open_a_bot_while_the_list_is_still_loading_and_says_so() {
    let host =
        TestHost::new(Rc::new(|_done| {}), immediate_idle_summary(), Rc::new(|_bot_id, done| done.complete(None)));
    let mut machine = BotsHomeMachine::new(host, "/bots", fresh_preferences(), 1_000, None);
    machine.mount();
    let h = Harness::mount(machine, view, (800.0, 600.0), false);
    assert!(h.by_role("status", "Loading Bots").is_some());
    assert_eq!(h.state().pathname(), "/bots");
}

/// ts: a Bots list that fails to load offers Try again, then opens the Bot once it loads
#[test]
fn a_bots_list_that_fails_to_load_offers_try_again_then_opens_the_bot_once_it_loads() {
    let fail = Rc::new(Cell::new(true));
    let planner = planner();
    let host = TestHost::new(
        Rc::new({
            let fail = Rc::clone(&fail);
            let planner = planner.clone();
            move |done| {
                if fail.get() {
                    done.complete(Err("not ready".to_owned()));
                } else {
                    done.complete(Ok(vec![planner.clone()]));
                }
            }
        }),
        immediate_idle_summary(),
        Rc::new(move |_bot_id, done| done.complete(Some(planner.clone()))),
    );
    let mut machine = BotsHomeMachine::new(host, "/bots", fresh_preferences(), 1_000, None);
    machine.mount();
    let mut h = Harness::mount(machine, view, (800.0, 600.0), false);
    let retry = h.by_role("button", "Try again").expect("Try again button");
    assert_eq!(h.state().pathname(), "/bots");
    assert!(has_text(&h, "Your Bots couldn’t be loaded"));
    fail.set(false);
    h.click_node(&retry);
    assert_eq!(h.state().pathname(), "/bots/bot-1/chat");
}

/// ts: old Profile, Advanced and settings links open the Bot's chat with its settings beside it
#[test]
fn old_profile_advanced_and_settings_links_open_the_bots_chat_with_its_settings_beside_it() {
    let cases: [(&str, &str, Option<&str>); 7] = [
        ("", "Settings", None),
        ("?page=profile", "Settings", None),
        ("?page=advanced", "Settings", None),
        ("?page=chat-activity", "Settings", None),
        ("?page=instructions", "Settings", Some("Instructions")),
        ("?page=interruptions", "Settings", Some("Quiet hours")),
        ("?page=memory", "Memory", None),
    ];
    for (query, tab, dialog) in cases {
        let host = two_bots(BTreeMap::new());
        let mut machine = BotsHomeMachine::new(host, &format!("/bots/bot-2{query}"), fresh_preferences(), 1_000, None);
        machine.mount();
        assert_eq!(machine.pathname(), "/bots/bot-2/chat", "{query}");
        assert_eq!(machine.open_panel_tab(), Some(tab), "{query}");
        if let Some(dialog) = dialog {
            assert_eq!(machine.panel().open_dialog_title(), Some(dialog), "{query}");
        }
    }
}

/// ts: the old Allowed without asking link opens Settings → Approvals
#[test]
fn the_old_allowed_without_asking_link_opens_settings_approvals() {
    let host = two_bots(BTreeMap::new());
    let mut machine = BotsHomeMachine::new(host, "/bots/bot-2?page=allowed", fresh_preferences(), 1_000, None);
    machine.mount();
    assert_eq!(machine.pathname(), "/settings");
    let location = machine.location();
    assert_eq!(location.query_param("section"), Some("approvals"));
}

/// ts: Open work is still a page, and its back goes to the chat with the Bot's settings open
#[test]
fn open_work_is_still_a_page_and_its_back_goes_to_the_chat_with_the_bots_settings_open() {
    let host = two_bots(BTreeMap::new());
    let mut machine = BotsHomeMachine::new(host, "/bots/bot-2?page=open-work", fresh_preferences(), 1_000, None);
    machine.mount();
    let mut h = Harness::mount(machine, view, (800.0, 600.0), false);
    let back = h.by_role("button", "Inbox").expect("the Bot's Open work back button");
    h.click_node(&back);
    assert_eq!(h.state().pathname(), "/bots/bot-2/chat");
    assert_eq!(h.state().open_panel_tab(), Some("Settings"));
}

#[derive(Clone)]
struct SetupTestHost {
    loaded: Rc<Cell<bool>>,
    presets: Rc<Vec<McpPresetState>>,
}

impl BotConnectionSetupHostHost for SetupTestHost {
    fn mcp_presets(&mut self, done: Completion<Result<Vec<McpPresetState>, String>>) {
        self.loaded.set(true);
        done.complete(Ok((*self.presets).clone()));
    }

    fn mcp_list(&mut self, done: Completion<Result<Vec<McpServerSummary>, String>>) {
        done.complete(Ok(Vec::new()));
    }
}

fn setup_view(host: &BotConnectionSetupHost<SetupTestHost>, _cx: &mut Cx<BotConnectionSetupHost<SetupTestHost>>) -> El {
    let look = Look::fallback(false);
    connection_setup_view(host, &look)
}

/// ts: a phone's Finish on your Mac opens the connection setup even with the Bots list closed
#[test]
fn a_phones_finish_on_your_mac_opens_the_connection_setup_even_with_the_bots_list_closed() {
    let loaded = Rc::new(Cell::new(false));
    let presets = vec![McpPresetState {
        preset: McpPresetSummary {
            id: "gmail".to_owned(),
            name: "Gmail".to_owned(),
            tagline: "Email from your Bots.".to_owned(),
        },
        server_id: "preset-gmail".to_owned(),
        configured: false,
        enabled: false,
        ready: false,
    }];
    let host = SetupTestHost { loaded: Rc::clone(&loaded), presets: Rc::new(presets) };
    let mut setup = BotConnectionSetupHost::new(host);
    setup.mount();
    assert!(loaded.get());
    let mut h = Harness::mount(setup, setup_view, (800.0, 600.0), false);
    h.update(|setup, _| {
        setup.handle_notification("bots:connections:setup", &json!({ "pluginId": "gmail" }));
        setup.pump();
    });
    let dialogs = h.all_by_role("dialog");
    assert!(!dialogs.is_empty(), "a setup dialog opens");
    assert!(dialogs.iter().any(|dialog| dialog.name().is_some_and(|name| name.contains("Gmail"))));
    assert!(has_text(&h, "Gmail"));
}

/// ts: /bots opens the Bot last looked at from a recent cached list while that list refreshes
#[test]
fn bots_opens_the_bot_last_looked_at_from_a_recent_cached_list_while_that_list_refreshes() {
    let preferences = last_viewed_preferences("bot-2", 50);
    let planner = planner();
    let inbox = inbox();
    let planner_for_get = planner.clone();
    let inbox_for_get = inbox.clone();
    let host = TestHost::new(
        Rc::new(|_done| {}),
        immediate_idle_summary(),
        Rc::new(move |bot_id, done| {
            let found = [&planner_for_get, &inbox_for_get].into_iter().find(|bot| bot.id == bot_id).cloned();
            done.complete(found);
        }),
    );
    let mut cache = BotQueryCache::new();
    cache.set_bots_list(&["bots", "active"], vec![planner, inbox], 1_000);
    let mut machine = BotsHomeMachine::with_cache(host, "/bots", preferences, cache, 1_000, Some(0));
    machine.mount();
    assert_eq!(machine.pathname(), "/bots/bot-2/chat");
}

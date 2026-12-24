//! `/bots` index navigation, `/bots/$botId` page routing and the Bot connection setup host
//! (`renderer/main/bots-view.tsx`, `renderer/main/bots/bot-sidebar-rows.ts`,
//! `renderer/main/bots/bot-create-menu.tsx`, `renderer/main/bots/bot-page-shell.tsx`,
//! `renderer/main/bots/bot-connection-setup-host.tsx`, `renderer/main/bots/use-connection-setup.tsx`,
//! `renderer/main/bots/bot-open-work-page.tsx`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::components::text::{Ink, Step, callout, empty_state, styled};
use aiden_ui::pal::Tone;
use rune::{Align, El, Side, Tx, col, el, row, text};

use crate::Look;
use crate::bots_view::{
    BotDefinition, BotNavigation, BotPageKind, BotPageTarget, BotPanelShowOptions, BotPanelState, BotPanelTab,
    BotQueryCache, BotRouteLocation, BotRouterHistory, Completion, bot_chat_path, bot_chat_route_bot_id,
    bot_list_location, bot_page_effects, bot_page_target, bot_route_bot_id, parse_bot_page_search,
};
use crate::shared_cards::popup_menu;
use crate::sidebar_preferences::{BotSidebarPreferences, last_viewed_bot_id};

/// How long `/bots` waits for chat-activity summaries before ordering Bots by their own updatedAt.
pub const SUMMARIES_GRACE_MS: i64 = 800;
/// How recent a cached Bots list must be for `/bots` to open the last viewed Bot from it while it
/// refreshes.
pub const CACHED_LIST_TRUST_MS: i64 = 5 * 60 * 1000;

/// The live summary fields the Bots sidebar rows and `/bots` ordering read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotLiveSummary {
    pub bot_id: String,
    pub preview: Option<String>,
    pub updated_at: Option<i64>,
    pub needs_you: bool,
    pub last_reply_at: Option<i64>,
    pub last_turn_end: Option<String>,
}

impl BotLiveSummary {
    pub fn idle(bot_id: impl Into<String>, updated_at: Option<i64>) -> Self {
        Self {
            bot_id: bot_id.into(),
            preview: None,
            updated_at,
            needs_you: false,
            last_reply_at: None,
            last_turn_end: None,
        }
    }
}

/// One Bot in the sidebar, ordered by newest chat activity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotSidebarRow {
    pub bot: BotDefinition,
    pub preview: Option<String>,
    pub activity_at: i64,
    pub needs_you: bool,
    pub last_reply_at: Option<i64>,
    pub last_turn_end: Option<String>,
}

/// `botSidebarRows`: newest activity first, then by name.
pub fn bot_sidebar_rows(bots: &[BotDefinition], summaries: &BTreeMap<String, BotLiveSummary>) -> Vec<BotSidebarRow> {
    let mut rows: Vec<BotSidebarRow> = bots
        .iter()
        .map(|bot| {
            let summary = summaries.get(&bot.id);
            BotSidebarRow {
                bot: bot.clone(),
                preview: summary.and_then(|summary| summary.preview.clone()),
                activity_at: summary.and_then(|summary| summary.updated_at).unwrap_or(bot.updated_at),
                needs_you: summary.is_some_and(|summary| summary.needs_you),
                last_reply_at: summary.and_then(|summary| summary.last_reply_at),
                last_turn_end: summary.and_then(|summary| summary.last_turn_end.clone()),
            }
        })
        .collect();
    rows.sort_by(|left, right| {
        right.activity_at.cmp(&left.activity_at).then_with(|| left.bot.name.cmp(&right.bot.name))
    });
    rows
}

/// The host the `/bots` surfaces read from.
pub trait BotsHomeHost {
    fn bots_list(&mut self, done: Completion<Result<Vec<BotDefinition>, String>>);
    fn live_summary(&mut self, bot_id: &str, done: Completion<Option<BotLiveSummary>>);
    fn bot_get(&mut self, bot_id: &str, done: Completion<Option<BotDefinition>>);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotsQueryStatus {
    Loading,
    Success,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SummarySlot {
    Pending,
    Ready(Option<BotLiveSummary>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Index,
    BotPage,
    Other,
}

#[derive(Debug)]
enum HomeEvent {
    List(Result<Vec<BotDefinition>, String>),
    Summary { bot_id: String, summary: Option<BotLiveSummary> },
    Bot { bot_id: String, bot: Option<BotDefinition> },
}

/// The `/bots` and `/bots/$botId` state machine: query state, summary grace timer, route effects,
/// the Bot panel and the create flow. Timers and IPC are explicit: tests advance [`Self::tick`] and
/// hosts complete [`Completion`] handles, then [`Self::pump`] applies the replies.
pub struct BotsHomeMachine<H: BotsHomeHost> {
    host: H,
    events: Rc<RefCell<VecDeque<HomeEvent>>>,
    history: BotRouterHistory,
    screen: Screen,
    preferences: BotSidebarPreferences,
    pub panel: BotPanelState,
    cache: BotQueryCache,
    stale_time_ms: Option<i64>,
    now_ms: i64,
    bots_status: BotsQueryStatus,
    bots_data: Option<Vec<BotDefinition>>,
    bots_data_updated_at: i64,
    bots_fetching: bool,
    summaries: BTreeMap<String, SummarySlot>,
    summary_requested: BTreeSet<String>,
    summaries_grace_over: bool,
    grace_deadline: Option<i64>,
    grace_fired: usize,
    effect_deps: Option<(bool, bool)>,
    index_unmounted: bool,
    unmounted: bool,
    pub creating: bool,
    pub templates_open: bool,
    pub create_menu_open: bool,
    page_bot_id: Option<String>,
    page_target: Option<BotPageTarget>,
    page_bot: Option<BotDefinition>,
    page_bot_loading: bool,
    page_bot_requested: Option<String>,
    page_effects_applied: bool,
}

impl<H: BotsHomeHost> BotsHomeMachine<H> {
    pub fn new(
        host: H,
        initial_path: &str,
        preferences: BotSidebarPreferences,
        now_ms: i64,
        stale_time_ms: Option<i64>,
    ) -> Self {
        Self::with_cache(host, initial_path, preferences, BotQueryCache::new(), now_ms, stale_time_ms)
    }

    pub fn with_cache(
        host: H,
        initial_path: &str,
        preferences: BotSidebarPreferences,
        cache: BotQueryCache,
        now_ms: i64,
        stale_time_ms: Option<i64>,
    ) -> Self {
        let location = BotRouteLocation::parse(initial_path);
        let pathname = location.pathname.clone();
        let screen = if pathname == "/bots" {
            Screen::Index
        } else if bot_route_bot_id(&pathname).is_some() && bot_chat_route_bot_id(&pathname).is_none() {
            Screen::BotPage
        } else {
            Screen::Other
        };
        Self {
            host,
            events: Rc::new(RefCell::new(VecDeque::new())),
            history: BotRouterHistory::new(location),
            screen,
            preferences,
            panel: BotPanelState::new(),
            cache,
            stale_time_ms,
            now_ms,
            bots_status: BotsQueryStatus::Loading,
            bots_data: None,
            bots_data_updated_at: 0,
            bots_fetching: false,
            summaries: BTreeMap::new(),
            summary_requested: BTreeSet::new(),
            summaries_grace_over: false,
            grace_deadline: None,
            grace_fired: 0,
            effect_deps: None,
            index_unmounted: false,
            unmounted: false,
            creating: false,
            templates_open: false,
            create_menu_open: false,
            page_bot_id: None,
            page_target: None,
            page_bot: None,
            page_bot_loading: false,
            page_bot_requested: None,
            page_effects_applied: false,
        }
    }

    /// Mounts the route: starts the Bots read (or trusts the cache while refreshing), or opens a
    /// Bot page's old-link target.
    pub fn mount(&mut self) {
        self.unmounted = false;
        match self.screen {
            Screen::Index => {
                self.index_unmounted = false;
                if let Some(cached) = self.cache.bots_list(&["bots", "active"]).cloned() {
                    self.bots_status = BotsQueryStatus::Success;
                    self.bots_data = Some(cached.bots);
                    self.bots_data_updated_at = cached.updated_at;
                    self.bots_fetching = false;
                    let stale = match self.stale_time_ms {
                        None => false,
                        Some(stale_time) => self.now_ms - cached.updated_at >= stale_time,
                    };
                    if stale {
                        self.start_list_fetch();
                    }
                } else {
                    self.bots_status = BotsQueryStatus::Loading;
                    self.bots_data = None;
                    self.start_list_fetch();
                }
            }
            Screen::BotPage => {
                let path = self.history.location().pathname.clone();
                if let Some(bot_id) = bot_route_bot_id(&path) {
                    let page = self.history.location().query_param("page").map(str::to_owned);
                    let target = bot_page_target(parse_bot_page_search(page.as_deref()));
                    self.page_bot_id = Some(bot_id);
                    self.page_target = Some(target);
                    self.page_bot_loading = true;
                }
            }
            Screen::Other => {}
        }
        self.pump();
    }

    pub fn location(&self) -> &BotRouteLocation {
        self.history.location()
    }

    pub fn pathname(&self) -> &str {
        &self.history.location().pathname
    }

    pub fn history_len(&self) -> usize {
        self.history.history_len()
    }

    pub fn panel(&self) -> &BotPanelState {
        &self.panel
    }

    pub fn preferences(&self) -> &BotSidebarPreferences {
        &self.preferences
    }

    pub fn cache(&self) -> &BotQueryCache {
        &self.cache
    }

    pub fn cache_mut(&mut self) -> &mut BotQueryCache {
        &mut self.cache
    }

    pub fn query_status(&self) -> &BotsQueryStatus {
        &self.bots_status
    }

    pub fn bots_data(&self) -> Option<&[BotDefinition]> {
        self.bots_data.as_deref()
    }

    pub fn page_bot(&self) -> Option<&BotDefinition> {
        self.page_bot.as_ref()
    }

    pub fn page_target(&self) -> Option<BotPageTarget> {
        self.page_target
    }

    pub fn pending_grace_timers(&self) -> usize {
        usize::from(self.grace_deadline.is_some())
    }

    pub fn fired_grace_timers(&self) -> usize {
        self.grace_fired
    }

    /// The Bot panel's active view title (`openPanelTab`), or `None` while closed.
    pub fn open_panel_tab(&self) -> Option<&'static str> {
        self.panel.active_view_title()
    }

    /// Navigates the route too, for host/router mounting.
    pub fn navigate(&mut self, navigation: &BotNavigation) {
        self.history.navigate(navigation);
    }

    /// Advances the explicit clock; a due summaries grace timer fires exactly once.
    pub fn tick(&mut self, now_ms: i64) {
        if now_ms > self.now_ms {
            self.now_ms = now_ms;
        }
        if let Some(deadline) = self.grace_deadline
            && !self.unmounted
            && !self.index_unmounted
            && self.now_ms >= deadline
        {
            self.grace_deadline = None;
            self.summaries_grace_over = true;
            self.grace_fired += 1;
        }
        self.pump();
    }

    /// Leaves the Bots index (`cleanup()` in the tests): its grace timer is cancelled.
    pub fn unmount(&mut self) {
        self.unmounted = true;
        self.grace_deadline = None;
        self.index_unmounted = true;
    }

    pub fn toggle_create_menu(&mut self) {
        self.create_menu_open = !self.create_menu_open;
    }

    pub fn click_new_bot(&mut self) {
        self.creating = true;
        self.create_menu_open = false;
        self.pump();
    }

    pub fn click_templates(&mut self) {
        self.templates_open = true;
        self.create_menu_open = false;
    }

    pub fn set_create_dialog_open(&mut self, open: bool) {
        self.creating = open;
        self.pump();
    }

    pub fn set_templates_dialog_open(&mut self, open: bool) {
        self.templates_open = open;
    }

    /// `Try again`: refetches the Bots list after an error.
    pub fn retry_list(&mut self) {
        self.bots_status = BotsQueryStatus::Loading;
        self.start_list_fetch();
        self.pump();
    }

    /// `queryClient.invalidateQueries({ queryKey: queryKeys.bots })`.
    pub fn invalidate_bots_queries(&mut self) {
        self.cache.invalidate_bots();
        self.start_list_fetch();
        self.pump();
    }

    /// Back from Open work or What I've learned: the chat with the Bot's settings open.
    pub fn back_to_settings(&mut self) {
        if let Some(bot_id) = self.page_bot_id.clone() {
            self.panel.show(BotPanelTab::Advanced, BotPanelShowOptions::for_bot(&bot_id));
            let navigation = BotNavigation::to(bot_chat_path(&bot_id));
            self.navigate(&navigation);
            self.screen = Screen::Other;
        }
        self.pump();
    }

    /// `allBots`: the Bot list, asked for.
    pub fn all_bots(&mut self) {
        let navigation = bot_list_location();
        self.navigate(&navigation);
        self.screen = Screen::Other;
        self.pump();
    }

    pub fn has_bots(&self) -> bool {
        matches!(self.bots_status, BotsQueryStatus::Success)
            && self.bots_data.as_ref().is_some_and(|bots| !bots.is_empty())
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.bots_status, BotsQueryStatus::Loading) && self.bots_data.is_none()
    }

    pub fn create_flow_open(&self) -> bool {
        self.creating
    }

    pub fn templates_dialog_open(&self) -> bool {
        self.templates_open
    }

    /// Drains host reply events and re-runs the requests/effects until stable.
    pub fn pump(&mut self) {
        for _ in 0..100_000 {
            let mut did = false;
            loop {
                let event = { self.events.borrow_mut().pop_front() };
                let Some(event) = event else { break };
                self.apply_event(event);
                did = true;
            }
            let started = self.sync_requests();
            let effects_changed = self.sync_effects();
            if !did && !started && !effects_changed && self.events.borrow().is_empty() {
                break;
            }
        }
    }

    fn start_list_fetch(&mut self) {
        if self.bots_fetching {
            return;
        }
        self.bots_fetching = true;
        let events = Rc::clone(&self.events);
        let done = Completion::new(move |result| {
            events.borrow_mut().push_back(HomeEvent::List(result));
        });
        self.host.bots_list(done);
    }

    fn apply_event(&mut self, event: HomeEvent) {
        match event {
            HomeEvent::List(result) => {
                self.bots_fetching = false;
                match result {
                    Ok(bots) => {
                        self.bots_status = BotsQueryStatus::Success;
                        self.bots_data_updated_at = self.now_ms;
                        self.bots_data = Some(bots.clone());
                        self.cache.set_bots_list(&["bots", "active"], bots, self.now_ms);
                    }
                    Err(error) => {
                        if self.bots_data.is_none() {
                            self.bots_status = BotsQueryStatus::Error(error);
                        }
                    }
                }
            }
            HomeEvent::Summary { bot_id, summary } => {
                if self.summary_requested.contains(&bot_id) {
                    self.summaries.insert(bot_id, SummarySlot::Ready(summary));
                }
            }
            HomeEvent::Bot { bot_id, bot } => {
                if self.page_bot_id.as_deref() == Some(bot_id.as_str()) {
                    self.page_bot = bot;
                    self.page_bot_loading = false;
                }
            }
        }
    }

    fn sync_requests(&mut self) -> bool {
        let mut started = false;
        match self.screen {
            Screen::Index => {
                let ids: Vec<String> = self
                    .bots_data
                    .as_ref()
                    .map(|bots| {
                        bots.iter()
                            .map(|bot| bot.id.clone())
                            .filter(|id| !self.summary_requested.contains(id))
                            .collect()
                    })
                    .unwrap_or_default();
                for bot_id in ids {
                    self.summary_requested.insert(bot_id.clone());
                    self.summaries.insert(bot_id.clone(), SummarySlot::Pending);
                    let events = Rc::clone(&self.events);
                    let result_bot_id = bot_id.clone();
                    let done = Completion::new(move |summary| {
                        events.borrow_mut().push_back(HomeEvent::Summary { bot_id: result_bot_id.clone(), summary });
                    });
                    self.host.live_summary(&bot_id, done);
                    started = true;
                }
            }
            Screen::BotPage => {
                if let Some(bot_id) = self.page_bot_id.clone()
                    && self.page_bot_requested.as_deref() != Some(bot_id.as_str())
                {
                    self.page_bot_requested = Some(bot_id.clone());
                    self.page_bot_loading = true;
                    let events = Rc::clone(&self.events);
                    let result_bot_id = bot_id.clone();
                    let done = Completion::new(move |bot| {
                        events.borrow_mut().push_back(HomeEvent::Bot { bot_id: result_bot_id.clone(), bot });
                    });
                    self.host.bot_get(&bot_id, done);
                    started = true;
                }
            }
            Screen::Other => {}
        }
        started
    }

    fn summaries_settled(&self) -> bool {
        let Some(bots) = &self.bots_data else { return true };
        bots.iter().all(|bot| matches!(self.summaries.get(&bot.id), Some(SummarySlot::Ready(_))))
    }

    fn summary_map(&self) -> BTreeMap<String, BotLiveSummary> {
        let mut map = BTreeMap::new();
        for bot_id in self.bots_data.iter().flatten().map(|bot| &bot.id) {
            if let Some(SummarySlot::Ready(Some(summary))) = self.summaries.get(bot_id) {
                map.insert(bot_id.clone(), summary.clone());
            }
        }
        map
    }

    fn sorted_rows(&self) -> Vec<BotSidebarRow> {
        let Some(bots) = &self.bots_data else { return Vec::new() };
        bot_sidebar_rows(bots, &self.summary_map())
    }

    fn index_target(&self, settled: bool, fresh_enough: bool, summaries_settled: bool) -> Option<String> {
        let bots = self.bots_data.as_ref()?;
        if bots.is_empty() {
            return None;
        }
        let live_ids: HashSet<String> = bots.iter().map(|bot| bot.id.clone()).collect();
        let viewed = last_viewed_bot_id(&self.preferences, &live_ids);
        if let Some(viewed) = viewed.as_deref()
            && (settled || fresh_enough)
        {
            return Some(viewed.to_owned());
        }
        if !settled {
            return None;
        }
        // Rows are ordered by chat activity once the summaries are in, else by the Bot's own
        // updatedAt; a summary that never answers must not keep /bots blank.
        if summaries_settled || self.summaries_grace_over {
            self.sorted_rows().first().map(|row| row.bot.id.clone())
        } else {
            None
        }
    }

    fn leave_index(&mut self) {
        self.grace_deadline = None;
        self.index_unmounted = true;
        self.screen = Screen::Other;
    }

    fn sync_effects(&mut self) -> bool {
        if self.screen == Screen::BotPage {
            if self.page_effects_applied {
                return false;
            }
            self.page_effects_applied = true;
            let Some(bot_id) = self.page_bot_id.clone() else { return false };
            let page = self.history.location().query_param("page").map(str::to_owned);
            let effects = bot_page_effects(&bot_id, page.as_deref());
            if let Some((tab, options)) = effects.panel_show {
                self.panel.show(tab, options);
            }
            if let Some(navigation) = effects.navigation {
                self.navigate(&navigation);
                self.screen = Screen::Other;
            }
            return true;
        }
        if self.screen != Screen::Index {
            return false;
        }
        let mut changed = false;
        let settled = matches!(self.bots_status, BotsQueryStatus::Success) && !self.bots_fetching;
        let fresh_enough = matches!(self.bots_status, BotsQueryStatus::Success)
            && self.now_ms - self.bots_data_updated_at < CACHED_LIST_TRUST_MS;
        let summaries_settled = self.summaries_settled();
        let deps = (settled, summaries_settled);
        if self.effect_deps != Some(deps) {
            changed = true;
            // The previous timer effect's cleanup clears any grace timer.
            self.grace_deadline = None;
            self.effect_deps = Some(deps);
            if !self.unmounted && !self.index_unmounted && settled && !summaries_settled {
                self.grace_deadline = Some(self.now_ms + SUMMARIES_GRACE_MS);
            }
        }
        let target = self.index_target(settled, fresh_enough, summaries_settled);
        if let Some(target) = target
            && !self.creating
            && !self.unmounted
            && !self.index_unmounted
        {
            let navigation = BotNavigation::to(bot_chat_path(&target)).replace(true);
            self.navigate(&navigation);
            self.leave_index();
            changed = true;
        }
        changed
    }
}

// ---------------------------------------------------------------------------
// Rune views
// ---------------------------------------------------------------------------

/// Group-card skeleton (`BotPageSkeleton`): a status named `label`.
pub fn bot_page_skeleton(label: &str, groups: &[usize], p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let mut root = col()
        .key(format!("bot-page-skeleton-{}", label.replace(' ', "-")))
        .role("status")
        .label(label.to_owned())
        .gap(16.0)
        .w_full();
    for (group_index, rows) in groups.iter().enumerate() {
        let mut group = col().key(format!("skeleton-group-{group_index}")).gap(8.0);
        group = group.child(el().h(14.0).w(112.0).radius(RADII.pill).fill(p.control));
        let mut card =
            col().key(format!("skeleton-card-{group_index}")).radius(RADII.card).fill(p.well).padding(12.0).gap(8.0);
        for row_index in 0..*rows {
            let spans = col()
                .gap(6.0)
                .grow(1.0)
                .child(el().h(12.0).w(128.0).radius(RADII.pill).fill(p.control))
                .child(el().h(10.0).w(224.0).radius(RADII.pill).fill(p.control));
            card = card.child(
                row()
                    .key(format!("skeleton-row-{group_index}-{row_index}"))
                    .items_center()
                    .gap(12.0)
                    .min_h(40.0)
                    .child(spans)
                    .child(el().h(28.0).w(96.0).radius(RADII.control).fill(p.control)),
            );
        }
        group = group.child(card);
        root = root.child(group);
    }
    root = root.child(text(format!("{label}…")).font(t.small).color(p.text3).a11y_hidden());
    root
}

fn create_flow_dialog<H: BotsHomeHost + 'static>(p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let close = Button::<BotsHomeMachine<H>>::new("bot-create-close", "Close")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| machine.set_create_dialog_open(false))
        .build(p, t);
    col()
        .key("bot-create-flow")
        .role("dialog")
        .label("New bot")
        .items_center()
        .w(420.0)
        .radius(RADII.dialog)
        .fill(p.popover)
        .padding(20.0)
        .gap(8.0)
        .child(styled("New bot", Step::Heading2, Ink::Primary, p, t))
        .child(styled("Give your Bot a name and tell it what you need.", Step::Small, Ink::Secondary, p, t))
        .child(close)
}

fn templates_dialog<H: BotsHomeHost + 'static>(p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let close = Button::<BotsHomeMachine<H>>::new("bot-templates-close", "Close")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| machine.set_templates_dialog_open(false))
        .build(p, t);
    col()
        .key("bot-templates-dialog")
        .role("dialog")
        .label("Templates")
        .items_center()
        .w(480.0)
        .radius(RADII.dialog)
        .fill(p.popover)
        .padding(20.0)
        .gap(8.0)
        .child(styled("Templates", Step::Heading2, Ink::Primary, p, t))
        .child(close)
}

fn index_view<H: BotsHomeHost + 'static>(machine: &BotsHomeMachine<H>, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let creating = machine.creating || machine.templates_open;
    if machine.has_bots() && !creating {
        return col().key("bots-index-opening").padding(20.0).w_full().child(bot_page_skeleton(
            "Opening your Bot",
            &[3],
            p,
            t,
        ));
    }
    let create_button = Button::<BotsHomeMachine<H>>::new("bots-toolbar-create", "Create")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::PLUS)
        .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| machine.toggle_create_menu())
        .build(p, t);
    let mut main_col = col().key("bots-index-main").w_full().gap(12.0).padding(20.0).child(
        row()
            .items_center()
            .justify_between()
            .child(styled("Bots", Step::Heading2, Ink::Primary, p, t))
            .child(create_button),
    );
    if machine.create_menu_open {
        let menu = popup_menu(
            col().key("bots-create-menu").role("menu").gap(2.0),
            "bots-toolbar-create",
            Side::Bottom,
            Align::End,
            p,
            |machine: &mut BotsHomeMachine<H>| machine.create_menu_open = false,
        )
        .child(
            Button::<BotsHomeMachine<H>>::new("bots-menu-new-bot", "New bot")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::BOT)
                .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| machine.click_new_bot())
                .build(p, t)
                .role("menuitem"),
        )
        .child(
            Button::<BotsHomeMachine<H>>::new("bots-menu-templates", "Templates")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::LAYOUT_TEMPLATE)
                .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| machine.click_templates())
                .build(p, t)
                .role("menuitem"),
        );
        main_col = main_col.child(menu);
    }
    let content = match &machine.bots_status {
        BotsQueryStatus::Error(raw) => {
            let err = aiden_shared::bots::secret_service_errors::bots_load_error(Some(raw.as_str()));
            let alert = callout("Your Bots couldn’t be loaded", Some(err.detail), Some(Tone::Red), p, t);
            let mut box_el = col().key("bots-index-error").gap(8.0).child(alert);
            if err.retry {
                let retry = Button::<BotsHomeMachine<H>>::new("bots-try-again", "Try again")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .icon(&lucide::ROTATE_CCW)
                    .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| machine.retry_list())
                    .build(p, t);
                box_el = box_el.child(row().child(retry));
            }
            box_el
        }
        BotsQueryStatus::Loading if machine.bots_data.is_none() => {
            col().key("bots-index-loading").child(bot_page_skeleton("Loading Bots", &[3], p, t))
        }
        _ => {
            let actions = row()
                .flex_wrap()
                .justify_center()
                .gap(8.0)
                .child(
                    Button::<BotsHomeMachine<H>>::new("bots-new-bot", "New bot")
                        .variant(Variant::Accent)
                        .size(Size::Medium)
                        .icon(&lucide::PLUS)
                        .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| machine.click_new_bot())
                        .build(p, t),
                )
                .child(
                    Button::<BotsHomeMachine<H>>::new("bots-templates", "Templates")
                        .variant(Variant::Filled)
                        .size(Size::Medium)
                        .icon(&lucide::LAYOUT_TEMPLATE)
                        .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| machine.click_templates())
                        .build(p, t),
                );
            col().key("bots-index-empty").child(empty_state(
                "No Bots yet",
                Some(
                    "A Bot is a helper with its own chat, memory and routines. Name one and tell it what you need, or start from a template."
                        .to_owned(),
                ),
                Some(actions),
                false,
                p,
                t,
            ))
        }
    };
    main_col = main_col.child(content);
    if machine.creating {
        main_col = main_col.child(create_flow_dialog::<H>(p, t));
    }
    if machine.templates_open {
        main_col = main_col.child(templates_dialog::<H>(p, t));
    }
    main_col
}

fn bot_page_view<H: BotsHomeHost + 'static>(machine: &BotsHomeMachine<H>, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let target = machine.page_target;
    let back_label = match (&target, &machine.page_bot) {
        (Some(BotPageTarget::Page(_)), Some(bot)) => bot.name.clone(),
        _ => "All Bots".to_owned(),
    };
    let back_button = Button::<BotsHomeMachine<H>>::new("bot-page-back", "")
        .icon_only()
        .icon(&lucide::CHEVRON_LEFT)
        .aria_label(back_label)
        .variant(Variant::Bar)
        .size(Size::Small)
        .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| {
            if matches!(machine.page_target, Some(BotPageTarget::Page(_))) && machine.page_bot.is_some() {
                machine.back_to_settings();
            } else {
                machine.all_bots();
            }
        })
        .build(p, t);
    let mut page = col().key("bot-page").w_full().gap(12.0).padding(20.0);
    match target {
        Some(BotPageTarget::Page(kind)) => {
            let title = match kind {
                BotPageKind::OpenWork => "Open work",
                BotPageKind::Learning => "What I've learned",
            };
            page = page.child(row().items_center().gap(8.0).child(back_button).child(styled(
                title,
                Step::Heading2,
                Ink::Primary,
                p,
                t,
            )));
            if machine.page_bot_loading && machine.page_bot.is_none() {
                page = page.child(bot_page_skeleton("Loading Bot", &[3, 2], p, t));
            } else if let Some(bot) = &machine.page_bot {
                page = page.child(styled(format!("{}, {}", title, bot.name), Step::Strong, Ink::Primary, p, t));
            } else {
                let all_bots = Button::<BotsHomeMachine<H>>::new("bot-page-all-bots", "All Bots")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(|machine: &mut BotsHomeMachine<H>, _tx: &mut Tx| machine.all_bots())
                    .build(p, t);
                page = page.child(empty_state(
                    "Bot not found",
                    Some("This Bot may have been deleted.".to_owned()),
                    Some(all_bots),
                    false,
                    p,
                    t,
                ));
            }
            page
        }
        _ => {
            page = page.child(bot_page_skeleton("Loading Bot", &[3, 2], p, t));
            page
        }
    }
}

/// The `/bots` view: the index states (loading, error, empty, opening) and the Bot pages.
pub fn bots_home_view<H: BotsHomeHost + 'static>(machine: &BotsHomeMachine<H>, look: &Look) -> El {
    let p = &look.p;
    let root = el().key("bots-home-root").w_full().h_full().fill(p.background);
    match &machine.screen {
        Screen::Index => root.child(index_view(machine, p, &look.t)),
        Screen::BotPage => root.child(bot_page_view(machine, p, &look.t)),
        Screen::Other => root.child(el().key("bots-other-route").w_full().h_full()),
    }
}

// ---------------------------------------------------------------------------
// Bot connection setup host (`bot-connection-setup-host.tsx`, `use-connection-setup.tsx`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpPresetSummary {
    pub id: String,
    pub name: String,
    pub tagline: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpPresetState {
    pub preset: McpPresetSummary,
    pub server_id: String,
    pub configured: bool,
    pub enabled: bool,
    pub ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerSummary {
    pub id: String,
    pub name: String,
    pub url: String,
}

/// `connectionSuggestionFor`: the connector catalog entries a Bot connection can start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotConnectionSuggestion {
    pub plugin_id: String,
    pub name: String,
    pub preset_id: String,
}

const CONNECTOR_NAMES: &[(&str, &str)] = &[
    ("gmail", "Gmail"),
    ("google-calendar", "Google Calendar"),
    ("google-drive", "Google Drive"),
    ("notion", "Notion"),
    ("slack", "Slack"),
    ("linear", "Linear"),
    ("github", "GitHub"),
    ("figma", "Figma"),
];

pub fn connection_suggestion_for(plugin_id: &str) -> Option<BotConnectionSuggestion> {
    CONNECTOR_NAMES.iter().find(|(id, _)| *id == plugin_id).map(|(id, name)| BotConnectionSuggestion {
        plugin_id: (*id).to_owned(),
        name: (*name).to_owned(),
        preset_id: (*id).to_owned(),
    })
}

pub trait BotConnectionSetupHostHost {
    fn mcp_presets(&mut self, done: Completion<Result<Vec<McpPresetState>, String>>);
    fn mcp_list(&mut self, done: Completion<Result<Vec<McpServerSummary>, String>>);
}

#[derive(Debug)]
enum ConnectionEvent {
    Presets(Result<Vec<McpPresetState>, String>),
    Servers(Result<Vec<McpServerSummary>, String>),
}

/// Mounted at the app root: opens a Bot connection's setup wherever the person is in the app when
/// main asks for it (`bots:connections:setup`).
pub struct BotConnectionSetupHost<H: BotConnectionSetupHostHost> {
    host: H,
    events: Rc<RefCell<VecDeque<ConnectionEvent>>>,
    pub presets: Vec<McpPresetState>,
    pub servers: Vec<McpServerSummary>,
    pub presets_loaded: bool,
    pub servers_loaded: bool,
    pub target: Option<McpPresetState>,
    pub toast: Option<String>,
    pub invalidated_live_summary: bool,
}

impl<H: BotConnectionSetupHostHost> BotConnectionSetupHost<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            events: Rc::new(RefCell::new(VecDeque::new())),
            presets: Vec::new(),
            servers: Vec::new(),
            presets_loaded: false,
            servers_loaded: false,
            target: None,
            toast: None,
            invalidated_live_summary: false,
        }
    }

    /// Mounts the host: reads the MCP presets and servers once.
    pub fn mount(&mut self) {
        let events = Rc::clone(&self.events);
        let presets_done = Completion::new(move |result| {
            events.borrow_mut().push_back(ConnectionEvent::Presets(result));
        });
        self.host.mcp_presets(presets_done);
        let events = Rc::clone(&self.events);
        let servers_done = Completion::new(move |result| {
            events.borrow_mut().push_back(ConnectionEvent::Servers(result));
        });
        self.host.mcp_list(servers_done);
        self.pump();
    }

    pub fn pump(&mut self) {
        loop {
            let event = { self.events.borrow_mut().pop_front() };
            let Some(event) = event else { break };
            match event {
                ConnectionEvent::Presets(Ok(presets)) => {
                    self.presets = presets;
                    self.presets_loaded = true;
                }
                ConnectionEvent::Presets(Err(_)) => {
                    self.presets_loaded = true;
                }
                ConnectionEvent::Servers(Ok(servers)) => {
                    self.servers = servers;
                    self.servers_loaded = true;
                }
                ConnectionEvent::Servers(Err(_)) => {
                    self.servers_loaded = true;
                }
            }
        }
    }

    /// `open(pluginId)`: the existing preset setup dialog for a Bot connection.
    pub fn open(&mut self, plugin_id: &str) -> bool {
        let Some(suggestion) = connection_suggestion_for(plugin_id) else {
            self.toast = Some("This connection can't be set up from here.".to_owned());
            return false;
        };
        let Some(state) = self.presets.iter().find(|state| state.preset.id == suggestion.preset_id).cloned() else {
            self.toast =
                Some(format!("{} isn't available to connect right now. Try again in a moment.", suggestion.name));
            return false;
        };
        self.target = Some(state);
        true
    }

    /// Handles a main-to-renderer notification; returns whether it opened setup.
    pub fn handle_notification(&mut self, channel: &str, payload: &serde_json::Value) -> bool {
        if channel != "bots:connections:setup" {
            return false;
        }
        let Some(plugin_id) = payload.get("pluginId").and_then(serde_json::Value::as_str) else {
            return false;
        };
        self.open(plugin_id)
    }

    pub fn close(&mut self) {
        self.target = None;
    }

    /// `onSaved`: a saved connection refreshes the Bots' live summaries.
    pub fn mark_saved(&mut self) {
        self.invalidated_live_summary = true;
    }

    pub fn dialog_open(&self) -> bool {
        self.target.is_some()
    }
}

/// The connection setup dialog (`PresetSetupDialog`, titled `Set up <preset name>`).
pub fn connection_setup_view<H: BotConnectionSetupHostHost + 'static>(
    host: &BotConnectionSetupHost<H>,
    look: &Look,
) -> El {
    let p = &look.p;
    let t = &look.t;
    let root = el().key("connection-setup-root").w_full().h_full().fill(p.background);
    let Some(target) = &host.target else {
        return root;
    };
    let title = format!("Set up {}", target.preset.name);
    let body = col()
        .key("connection-setup-body")
        .gap(8.0)
        .child(styled(format!("Connect {} to your Bots.", target.preset.name), Step::Regular, Ink::Primary, p, t))
        .child(styled("Finish setup here on your Mac.", Step::Small, Ink::Secondary, p, t));
    let footer = Button::<BotConnectionSetupHost<H>>::new("connection-setup-close", "Close")
        .variant(Variant::Filled)
        .size(Size::Small)
        .on_press(|host: &mut BotConnectionSetupHost<H>, _tx: &mut Tx| host.close())
        .build(p, t);
    let mut state = DialogState::new();
    state.open = true;
    root.child(dialog(
        DialogFrame {
            key: "mcp-preset-setup",
            title: &title,
            description: Some(&target.preset.tagline),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: (800.0, 600.0),
        },
        &state,
        body,
        Some(footer),
        |host: &mut BotConnectionSetupHost<H>, _tx: &mut Tx| host.close(),
        &look.m,
        p,
        t,
    ))
}

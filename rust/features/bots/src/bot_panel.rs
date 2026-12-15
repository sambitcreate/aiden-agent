//! The Bot side panel (`renderer/main/bots/bot-panel-context.tsx`,
//! `bot-panel-files.tsx`, `bot-panel-library.ts`, `bot-panel-activity.tsx`,
//! `bot-panel-overview.tsx`, `bot-panel-header.tsx`, `renderer/lib/use-bot-live.ts`,
//! `renderer/main/bots/use-bot-sidebar-preferences.ts`).
//!
//! The panel has its own open flag, tab, width key and focus hand-off, kept apart from the
//! workspace Environment panel. Its data layer is here too: the shared per-Bot live
//! subscription with remembered views, the Library's classification, NFD-safe matching and
//! chronological bucketing, the Activity log's turn walk, the files state machine with
//! stale-while-refresh, routines and memory state and the Rune panel view.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use aiden_icons::lucide;
pub use aiden_shared::bots::activity::BotToolPhase;
use aiden_shared::bots::activity::{bot_phase_word, bot_step_infinitive};
pub use aiden_shared::bots::routes::bot_chat_route_bot_id;
use aiden_shared::text_match::{MatchRange, match_item};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::text::{Ink, Step, heading, styled};
use aiden_ui::{FocusExt, Pal, Type};
use rune::{Cx, El, Key, TextEdit, Tx, col, el, row, text, text_input};

// ---------------------------------------------------------------------------------------------
// Panel context, persistence and routing
// ---------------------------------------------------------------------------------------------

pub const BOT_PANEL_ID: &str = "bot-panel";
pub const BOT_PANEL_OPEN_KEY: &str = "aiden-agent.bot-panel.open";
pub const BOT_PANEL_TAB_KEY: &str = "aiden-agent.bot-panel.tab";
pub const BOT_PANEL_WIDTH_KEY: &str = "aiden-agent.bot-panel.width";
pub const BOT_PANEL_SUGGESTED_HIDDEN_PREFIX: &str = "aiden-agent.bot-panel.suggested-hidden.";
pub const BOT_PANEL_TOGGLE_KEY: &str = "bot-panel-toggle";

/// `BOT_PANEL_TABS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotPanelTab {
    Activity,
    Files,
    Memory,
    Routines,
    Browser,
    Computer,
    Advanced,
}

impl BotPanelTab {
    pub const ALL: [BotPanelTab; 7] =
        [Self::Activity, Self::Files, Self::Memory, Self::Routines, Self::Browser, Self::Computer, Self::Advanced];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Files => "files",
            Self::Memory => "memory",
            Self::Routines => "routines",
            Self::Browser => "browser",
            Self::Computer => "computer",
            Self::Advanced => "advanced",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tab| tab.as_str() == value)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Files => "Library",
            Self::Advanced => "Settings",
            Self::Memory => "Memory",
            Self::Routines => "Routines",
            Self::Browser => "Browser",
            Self::Computer => "Computer",
        }
    }
}

/// `BOT_PANEL_PRIMARY_TABS`.
pub const BOT_PANEL_PRIMARY_TABS: [(BotPanelTab, &str); 3] =
    [(BotPanelTab::Activity, "Activity"), (BotPanelTab::Files, "Library"), (BotPanelTab::Advanced, "Settings")];

pub fn is_bot_panel_sub_view(tab: BotPanelTab) -> bool {
    matches!(tab, BotPanelTab::Memory | BotPanelTab::Routines | BotPanelTab::Browser | BotPanelTab::Computer)
}

pub fn bot_panel_sub_view_title(tab: BotPanelTab) -> Option<&'static str> {
    match tab {
        BotPanelTab::Memory => Some("Memory"),
        BotPanelTab::Routines => Some("Routines"),
        BotPanelTab::Browser => Some("Browser"),
        BotPanelTab::Computer => Some("Computer"),
        _ => None,
    }
}

/// A localStorage-like store. Storage may be missing or refuse writes: the panel then works
/// for this session only.
pub trait PanelStorage {
    fn get_item(&self, key: &str) -> Result<Option<String>, String>;
    fn set_item(&self, key: &str, value: &str) -> Result<(), String>;
    fn remove_item(&self, key: &str) -> Result<(), String> {
        let _ignored = key;
        Ok(())
    }
}

/// An in-memory storage shared by clones (tests and headless hosts).
#[derive(Clone, Default)]
pub struct MemoryPanelStorage {
    data: Rc<RefCell<HashMap<String, String>>>,
}

impl MemoryPanelStorage {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.data.borrow().get(key).cloned()
    }

    pub fn set(&self, key: &str, value: &str) {
        self.data.borrow_mut().insert(key.to_owned(), value.to_owned());
    }

    pub fn remove(&self, key: &str) {
        self.data.borrow_mut().remove(key);
    }

    pub fn keys(&self) -> Vec<String> {
        self.data.borrow().keys().cloned().collect()
    }
}

impl PanelStorage for MemoryPanelStorage {
    fn get_item(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.get(key))
    }

    fn set_item(&self, key: &str, value: &str) -> Result<(), String> {
        self.set(key, value);
        Ok(())
    }

    fn remove_item(&self, key: &str) -> Result<(), String> {
        self.remove(key);
        Ok(())
    }
}

fn read_stored(storage: &Rc<dyn PanelStorage>, key: &str) -> Option<String> {
    storage.get_item(key).ok().flatten()
}

fn write_stored(storage: &Rc<dyn PanelStorage>, key: &str, value: &str) {
    let _ignored = storage.set_item(key, value);
}

fn parse_bot_panel_tab(value: Option<&str>) -> BotPanelTab {
    value.and_then(BotPanelTab::parse).unwrap_or(BotPanelTab::Activity)
}

static LAST_PANEL_REQUEST_KEY: AtomicU64 = AtomicU64::new(0);

fn next_panel_request_key() -> u64 {
    LAST_PANEL_REQUEST_KEY.fetch_add(1, Ordering::SeqCst) + 1
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPanelFileRequest {
    pub bot_id: String,
    pub path: String,
    pub key: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotAdvancedSection {
    Instructions,
    QuietHours,
    Model,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPanelSectionRequest {
    pub bot_id: String,
    pub section: BotAdvancedSection,
    pub key: u64,
}

/// `BotPanelShowOptions`: a file to select or an Advanced spot needs the Bot it belongs to.
#[derive(Clone, Debug, Default)]
pub struct BotPanelShowOptions {
    pub bot_id: Option<String>,
    pub path: Option<String>,
    pub section: Option<BotAdvancedSection>,
    pub return_focus: Option<String>,
}

impl BotPanelShowOptions {
    pub fn path(bot_id: impl Into<String>, path: impl Into<String>) -> Self {
        Self { bot_id: Some(bot_id.into()), path: Some(path.into()), ..Self::default() }
    }

    pub fn section(bot_id: impl Into<String>, section: BotAdvancedSection) -> Self {
        Self { bot_id: Some(bot_id.into()), section: Some(section), ..Self::default() }
    }

    pub fn unscoped_path(path: impl Into<String>) -> Self {
        Self { bot_id: None, path: Some(path.into()), ..Self::default() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPanelState {
    pub open: bool,
    pub tab: BotPanelTab,
    pub file_request: Option<BotPanelFileRequest>,
    pub section_request: Option<BotPanelSectionRequest>,
    pub focus_request: u64,
}

impl BotPanelState {
    fn initial(storage: &Rc<dyn PanelStorage>) -> Self {
        Self {
            open: read_stored(storage, BOT_PANEL_OPEN_KEY).as_deref() == Some("true"),
            tab: parse_bot_panel_tab(read_stored(storage, BOT_PANEL_TAB_KEY).as_deref()),
            file_request: None,
            section_request: None,
            focus_request: 0,
        }
    }
}

pub fn is_bot_panel_focus_key(key: &str) -> bool {
    key.starts_with("bot-panel-") && key != BOT_PANEL_TOGGLE_KEY
}

/// A focus target in the app's return-focus world. Bot panel elements never carry an
/// environment surface, so the workspace panel never mistakes their focus for its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusElement {
    pub key: String,
    pub environment_surface: Option<String>,
}

impl FocusElement {
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into(), environment_surface: None }
    }

    pub fn in_environment(key: impl Into<String>, surface: impl Into<String>) -> Self {
        Self { key: key.into(), environment_surface: Some(surface.into()) }
    }
}

/// `shouldRestoreEnvironmentFocus`: only focus inside the named environment surface restores it.
pub fn should_restore_environment_focus(active: Option<&FocusElement>, surface: &str) -> bool {
    active.and_then(|a| a.environment_surface.as_deref()) == Some(surface)
}

type PanelListener = Rc<dyn Fn()>;

struct PanelInner {
    storage: Rc<dyn PanelStorage>,
    state: BotPanelState,
    pending_focus: bool,
    return_focus: Option<String>,
    focus: Option<String>,
    routed_bot_id: Option<String>,
    listeners: HashMap<u64, PanelListener>,
    next_listener: u64,
}

/// The Bot panel's state and actions (the shared context in React). A store handle clones
/// cheaply and shares state with its actions.
#[derive(Clone)]
pub struct BotPanelStore {
    inner: Rc<RefCell<PanelInner>>,
    actions: BotPanelActions,
}

/// Panel actions keep one identity for the store's lifetime, so a component that only acts does
/// not re-render with panel state.
#[derive(Clone)]
pub struct BotPanelActions {
    inner: Rc<RefCell<PanelInner>>,
}

impl PartialEq for BotPanelActions {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for BotPanelActions {}

impl std::fmt::Debug for BotPanelActions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("BotPanelActions").field(&self.stable_id()).finish()
    }
}

impl BotPanelActions {
    /// The stable identity of this action set (pointer equality in the running app).
    pub fn stable_id(&self) -> usize {
        Rc::as_ptr(&self.inner) as usize
    }

    fn notify_after<T>(result: T, listeners: Vec<PanelListener>) -> T {
        for listener in listeners {
            listener();
        }
        result
    }

    fn persist(inner: &PanelInner) {
        write_stored(&inner.storage, BOT_PANEL_OPEN_KEY, if inner.state.open { "true" } else { "false" });
        write_stored(&inner.storage, BOT_PANEL_TAB_KEY, inner.state.tab.as_str());
    }

    fn request_focus(inner: &mut PanelInner, return_to: Option<String>) {
        if !inner.state.open {
            let active = inner.focus.clone();
            let target = return_to.or_else(|| active.filter(|key| !is_bot_panel_focus_key(key)));
            if target.is_some() {
                inner.return_focus = target;
            }
        }
        inner.pending_focus = true;
        inner.state.focus_request += 1;
    }

    /// `show`: open on `tab`, optionally selecting the Bot's file or Advanced section.
    pub fn show(&self, tab: BotPanelTab, options: BotPanelShowOptions) {
        let (listeners, changed) = {
            let mut inner = self.inner.borrow_mut();
            let was_open = inner.state.open;
            let was_tab = inner.state.tab;
            Self::request_focus(&mut inner, options.return_focus);
            let file_request = match (&options.path, &options.bot_id) {
                (Some(path), Some(bot_id)) => Some(BotPanelFileRequest {
                    bot_id: bot_id.clone(),
                    path: path.clone(),
                    key: next_panel_request_key(),
                }),
                _ => None,
            };
            let section_request = match (options.section, &options.bot_id) {
                (Some(section), Some(bot_id)) => {
                    Some(BotPanelSectionRequest { bot_id: bot_id.clone(), section, key: next_panel_request_key() })
                }
                _ => None,
            };
            let state = &mut inner.state;
            state.open = true;
            state.tab = tab;
            if file_request.is_some() {
                state.file_request = file_request;
            }
            if section_request.is_some() {
                state.section_request = section_request;
            }
            Self::persist(&inner);
            let changed = !was_open || was_tab != tab;
            let listeners = inner.listeners.values().cloned().collect();
            (listeners, changed)
        };
        if changed {
            Self::notify_after((), listeners);
        }
    }

    /// `reveal`: open on `tab` without moving focus.
    pub fn reveal(&self, tab: BotPanelTab) {
        let listeners = {
            let mut inner = self.inner.borrow_mut();
            if inner.state.open && inner.state.tab == tab {
                return;
            }
            inner.state.open = true;
            inner.state.tab = tab;
            Self::persist(&inner);
            inner.listeners.values().cloned().collect::<Vec<_>>()
        };
        Self::notify_after((), listeners);
    }

    /// `setTab`.
    pub fn set_tab(&self, tab: BotPanelTab) {
        let listeners = {
            let mut inner = self.inner.borrow_mut();
            if inner.state.tab == tab {
                return;
            }
            inner.state.tab = tab;
            Self::persist(&inner);
            inner.listeners.values().cloned().collect::<Vec<_>>()
        };
        Self::notify_after((), listeners);
    }

    /// `toggle`: close when open, else open on the remembered tab and ask for focus.
    pub fn toggle(&self) {
        if self.inner.borrow().state.open {
            self.close();
            return;
        }
        let listeners = {
            let mut inner = self.inner.borrow_mut();
            Self::request_focus(&mut inner, None);
            inner.state.open = true;
            Self::persist(&inner);
            inner.listeners.values().cloned().collect::<Vec<_>>()
        };
        Self::notify_after((), listeners);
    }

    /// `close`: closing with focus inside returns it to what had focus before (else the toggle).
    pub fn close(&self) {
        let listeners = {
            let mut inner = self.inner.borrow_mut();
            let active_inside = inner.focus.as_deref().is_some_and(is_bot_panel_focus_key);
            if active_inside {
                let target = inner.return_focus.clone().unwrap_or_else(|| BOT_PANEL_TOGGLE_KEY.to_owned());
                inner.focus = Some(target);
            }
            inner.pending_focus = false;
            if !inner.state.open {
                return;
            }
            inner.state.open = false;
            Self::persist(&inner);
            inner.listeners.values().cloned().collect::<Vec<_>>()
        };
        Self::notify_after((), listeners);
    }

    /// `consumeFocusRequest`: true once after a person-initiated open.
    pub fn consume_focus_request(&self) -> bool {
        let mut inner = self.inner.borrow_mut();
        let pending = inner.pending_focus;
        inner.pending_focus = false;
        pending
    }
}

impl BotPanelStore {
    /// Reads the saved open flag and tab and writes them once (the provider's mount effects).
    pub fn new(storage: Rc<dyn PanelStorage>) -> Self {
        let state = BotPanelState::initial(&storage);
        write_stored(&storage, BOT_PANEL_OPEN_KEY, if state.open { "true" } else { "false" });
        write_stored(&storage, BOT_PANEL_TAB_KEY, state.tab.as_str());
        let inner = Rc::new(RefCell::new(PanelInner {
            storage,
            state,
            pending_focus: false,
            return_focus: None,
            focus: None,
            routed_bot_id: None,
            listeners: HashMap::new(),
            next_listener: 1,
        }));
        Self { actions: BotPanelActions { inner: Rc::clone(&inner) }, inner }
    }

    pub fn actions(&self) -> &BotPanelActions {
        &self.actions
    }

    pub fn state(&self) -> BotPanelState {
        self.inner.borrow().state.clone()
    }

    pub fn is_open(&self) -> bool {
        self.inner.borrow().state.open
    }

    pub fn tab(&self) -> BotPanelTab {
        self.inner.borrow().state.tab
    }

    pub fn file_request(&self) -> Option<BotPanelFileRequest> {
        self.inner.borrow().state.file_request.clone()
    }

    pub fn section_request(&self) -> Option<BotPanelSectionRequest> {
        self.inner.borrow().state.section_request.clone()
    }

    pub fn focus_request(&self) -> u64 {
        self.inner.borrow().state.focus_request
    }

    /// The current focus key, as the host's focus world reports it.
    pub fn set_focused(&mut self, key: Option<&str>) {
        self.inner.borrow_mut().focus = key.map(str::to_owned);
    }

    pub fn focused(&self) -> Option<String> {
        self.inner.borrow().focus.clone()
    }

    pub fn focus_inside_panel(&self) -> bool {
        self.inner.borrow().focus.as_deref().is_some_and(is_bot_panel_focus_key)
    }

    pub fn return_focus(&self) -> Option<String> {
        self.inner.borrow().return_focus.clone()
    }

    /// The active element, as the app's return-focus logic sees it.
    pub fn active_element(&self) -> Option<FocusElement> {
        self.inner.borrow().focus.clone().map(FocusElement::new)
    }

    /// `routedBotId` follows the router. A pending request for another Bot is dropped; a page
    /// that is not a Bot chat (`None`) keeps it for when that Bot's chat opens.
    pub fn set_routed_bot_id(&self, routed_bot_id: Option<String>) {
        let listeners = {
            let mut inner = self.inner.borrow_mut();
            inner.routed_bot_id = routed_bot_id.clone();
            let Some(routed) = routed_bot_id else { return };
            let drop_file = inner.state.file_request.as_ref().is_some_and(|r| r.bot_id != routed);
            let drop_section = inner.state.section_request.as_ref().is_some_and(|r| r.bot_id != routed);
            if !drop_file && !drop_section {
                return;
            }
            if drop_file {
                inner.state.file_request = None;
            }
            if drop_section {
                inner.state.section_request = None;
            }
            inner.listeners.values().cloned().collect::<Vec<_>>()
        };
        for listener in listeners {
            listener();
        }
    }

    pub fn routed_bot_id(&self) -> Option<String> {
        self.inner.borrow().routed_bot_id.clone()
    }

    /// Subscribe to panel state changes; returns a listener token.
    pub fn subscribe(&self, listener: impl Fn() + 'static) -> u64 {
        let mut inner = self.inner.borrow_mut();
        let id = inner.next_listener;
        inner.next_listener += 1;
        inner.listeners.insert(id, Rc::new(listener));
        id
    }

    pub fn unsubscribe(&self, id: u64) {
        self.inner.borrow_mut().listeners.remove(&id);
    }

    /// The width save of `useWorkbenchWidth` for this panel's own key.
    pub fn save_width(&self, width: f64) {
        let rounded = width.round() as i64;
        let _ignored = self.inner.borrow().storage.set_item(BOT_PANEL_WIDTH_KEY, &rounded.to_string());
    }
}

struct RouterInner {
    pathname: String,
    listeners: HashMap<u64, Rc<dyn Fn(&str)>>,
    next_id: u64,
}

/// A small memory router that emits `onResolved` for the Bot panel provider.
#[derive(Clone)]
pub struct MemoryRouter {
    inner: Rc<RefCell<RouterInner>>,
}

impl MemoryRouter {
    pub fn new(initial_path: &str) -> Self {
        Self {
            inner: Rc::new(RefCell::new(RouterInner {
                pathname: initial_path.to_owned(),
                listeners: HashMap::new(),
                next_id: 1,
            })),
        }
    }

    pub fn pathname(&self) -> String {
        self.inner.borrow().pathname.clone()
    }

    pub fn navigate(&self, to: &str) {
        self.inner.borrow_mut().pathname = to.to_owned();
    }

    pub fn load(&self) {}

    pub fn emit_on_resolved(&self) {
        let path = self.pathname();
        let listeners: Vec<_> = self.inner.borrow().listeners.values().cloned().collect();
        for listener in listeners {
            listener(&path);
        }
    }

    pub fn subscribe_on_resolved(&self, listener: impl Fn(&str) + 'static) -> RouterSubscription {
        let mut inner = self.inner.borrow_mut();
        let id = inner.next_id;
        inner.next_id += 1;
        inner.listeners.insert(id, Rc::new(listener));
        RouterSubscription { inner: Rc::downgrade(&self.inner), id }
    }

    pub fn listener_count(&self) -> usize {
        self.inner.borrow().listeners.len()
    }
}

/// A router subscription; dropping it removes the listener (unmounting the provider).
pub struct RouterSubscription {
    inner: Weak<RefCell<RouterInner>>,
    id: u64,
}

impl Drop for RouterSubscription {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.borrow_mut().listeners.remove(&self.id);
        }
    }
}

/// `RoutedBotPanelProvider`: follows `onResolved` and feeds the routed Bot id to the panel.
pub struct RoutedBotPanelProvider {
    pub store: BotPanelStore,
    router: MemoryRouter,
    _subscription: RouterSubscription,
}

impl RoutedBotPanelProvider {
    pub fn mount(router: MemoryRouter, store: BotPanelStore) -> Self {
        let initial = bot_chat_route_bot_id(&router.pathname());
        store.set_routed_bot_id(initial);
        let store_for_listener = store.clone();
        let subscription = router.subscribe_on_resolved(move |pathname| {
            store_for_listener.set_routed_bot_id(bot_chat_route_bot_id(pathname));
        });
        Self { store, router, _subscription: subscription }
    }

    pub fn router(&self) -> &MemoryRouter {
        &self.router
    }
}

// Panel width --------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelWidthBounds {
    pub min: f64,
    pub max: f64,
    pub default_width: f64,
}

pub const BOT_PANEL_WIDTH_BOUNDS: PanelWidthBounds = PanelWidthBounds { min: 400.0, max: 720.0, default_width: 440.0 };

/// `useWorkbenchWidth` for the Bot panel's own width key.
#[derive(Clone)]
pub struct BotPanelWidthState {
    storage: Rc<dyn PanelStorage>,
    pub bounds: PanelWidthBounds,
    pub preferred_width: f64,
    pub resizing: bool,
}

impl BotPanelWidthState {
    pub fn new(storage: Rc<dyn PanelStorage>, bounds: PanelWidthBounds) -> Self {
        let saved = read_stored(&storage, BOT_PANEL_WIDTH_KEY).and_then(|v| v.trim().parse::<f64>().ok());
        let preferred_width = match saved {
            Some(v) if v.is_finite() => v.clamp(bounds.min, bounds.max),
            _ => bounds.default_width,
        };
        Self { storage, bounds, preferred_width, resizing: false }
    }

    pub fn set_preferred_width(&mut self, width: f64) {
        self.preferred_width = width.clamp(self.bounds.min, self.bounds.max);
    }

    pub fn commit_preferred_width(&mut self, width: f64) {
        self.set_preferred_width(width);
        let _ignored = self.storage.set_item(BOT_PANEL_WIDTH_KEY, &(self.preferred_width.round() as i64).to_string());
    }

    /// The separator's keyboard resize: ArrowLeft/Right step, Home min, End max.
    pub fn handle_separator_key(&mut self, key: Key) -> bool {
        let next = match key {
            Key::Home => self.bounds.min,
            Key::End => self.bounds.max,
            Key::Left => self.preferred_width - 24.0,
            Key::Right => self.preferred_width + 24.0,
            _ => return false,
        };
        self.commit_preferred_width(next);
        true
    }
}

// ---------------------------------------------------------------------------------------------
// Transcript, live events and the shared per-Bot live store
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BotSessionState {
    #[default]
    Idle,
    Running,
}

impl BotSessionState {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotTranscriptToolCall {
    pub id: String,
    pub name: String,
    pub kind: BotToolPhase,
    pub label: String,
    pub detail: Option<String>,
    pub app: Option<String>,
}

impl BotTranscriptToolCall {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: BotToolPhase, label: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into(), kind, label: label.into(), detail: None, app: None }
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    Stop,
    Length,
    ToolUse,
    Error,
    Aborted,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolResultStatus {
    Ok,
    Failed,
    Blocked,
    Stopped,
}

impl ToolResultStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotTranscriptEntry {
    User {
        id: String,
        text: String,
        image_count: u32,
        at: Option<i64>,
    },
    Routine {
        id: String,
        label: String,
        text: String,
        at: Option<i64>,
    },
    Assistant {
        id: String,
        text: String,
        tool_calls: Vec<BotTranscriptToolCall>,
        stop_reason: StopReason,
        at: Option<i64>,
    },
    ToolResult {
        id: String,
        tool_call_id: String,
        tool_name: String,
        is_error: bool,
        status: ToolResultStatus,
        at: Option<i64>,
    },
    File {
        id: String,
        path: String,
        operation: String,
        at: Option<i64>,
    },
    QuestionAnswer {
        id: String,
        text: String,
        at: Option<i64>,
    },
    HandoffResult {
        id: String,
        at: Option<i64>,
    },
    BotMessage {
        id: String,
        kind: String,
        bot_id: String,
        bot_name: String,
        text: String,
        at: Option<i64>,
    },
    Notice {
        id: String,
        notice: String,
    },
    FailedTurn {
        id: String,
        retry_text: Option<String>,
        at: Option<i64>,
    },
}

impl BotTranscriptEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::User { id, .. }
            | Self::Routine { id, .. }
            | Self::Assistant { id, .. }
            | Self::ToolResult { id, .. }
            | Self::File { id, .. }
            | Self::QuestionAnswer { id, .. }
            | Self::HandoffResult { id, .. }
            | Self::BotMessage { id, .. }
            | Self::Notice { id, .. }
            | Self::FailedTurn { id, .. } => id,
        }
    }

    pub fn at(&self) -> Option<i64> {
        match self {
            Self::User { at, .. }
            | Self::Routine { at, .. }
            | Self::Assistant { at, .. }
            | Self::ToolResult { at, .. }
            | Self::File { at, .. }
            | Self::QuestionAnswer { at, .. }
            | Self::HandoffResult { at, .. }
            | Self::BotMessage { at, .. }
            | Self::FailedTurn { at, .. } => *at,
            Self::Notice { .. } => None,
        }
    }

    pub fn user(id: &str, text: &str) -> Self {
        Self::User { id: id.to_owned(), text: text.to_owned(), image_count: 0, at: None }
    }

    pub fn routine(id: &str, label: &str, text: &str, at: i64) -> Self {
        Self::Routine { id: id.to_owned(), label: label.to_owned(), text: text.to_owned(), at: Some(at) }
    }

    pub fn assistant(
        id: &str,
        text: &str,
        tool_calls: Vec<BotTranscriptToolCall>,
        stop_reason: StopReason,
        at: Option<i64>,
    ) -> Self {
        Self::Assistant { id: id.to_owned(), text: text.to_owned(), tool_calls, stop_reason, at }
    }

    pub fn tool_result(
        id: &str,
        tool_call_id: &str,
        tool_name: &str,
        is_error: bool,
        status: ToolResultStatus,
    ) -> Self {
        Self::ToolResult {
            id: id.to_owned(),
            tool_call_id: tool_call_id.to_owned(),
            tool_name: tool_name.to_owned(),
            is_error,
            status,
            at: None,
        }
    }

    /// The chip label for a file the Bot wrote or edited (`Open groceries.md`).
    pub fn file_chip_label(path: &str) -> String {
        let name = path.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(path);
        format!("Open {name}")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotLiveSnapshot {
    pub bot_id: String,
    pub epoch: String,
    pub seq: u64,
    pub entries: Vec<BotTranscriptEntry>,
    pub partial: Option<String>,
    pub state: BotSessionState,
    pub question: Option<serde_json::Value>,
    pub activity: Option<serde_json::Value>,
    pub queued: Vec<serde_json::Value>,
}

impl BotLiveSnapshot {
    pub fn idle(bot_id: &str) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            epoch: "e1".to_owned(),
            seq: 0,
            entries: Vec::new(),
            partial: None,
            state: BotSessionState::Idle,
            question: None,
            activity: None,
            queued: Vec::new(),
        }
    }

    pub fn with_entries(bot_id: &str, entries: Vec<BotTranscriptEntry>) -> Self {
        Self { entries, ..Self::idle(bot_id) }
    }

    pub fn with_user_text(bot_id: &str, text: &str) -> Self {
        let entry = BotTranscriptEntry::user(&format!("{bot_id}-u0"), text);
        Self { entries: vec![entry], ..Self::idle(bot_id) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum BotLiveEventBody {
    Entry(BotTranscriptEntry),
    Partial(Option<String>),
    State(BotSessionState),
    Snapshot(Box<BotLiveSnapshot>),
    Activity(Option<serde_json::Value>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotLiveEvent {
    pub bot_id: String,
    pub epoch: String,
    pub seq: u64,
    pub body: BotLiveEventBody,
}

impl BotLiveEvent {
    pub fn entry(bot_id: &str, epoch: &str, seq: u64, entry: BotTranscriptEntry) -> Self {
        Self { bot_id: bot_id.to_owned(), epoch: epoch.to_owned(), seq, body: BotLiveEventBody::Entry(entry) }
    }

    pub fn partial(bot_id: &str, epoch: &str, seq: u64, text: &str) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            epoch: epoch.to_owned(),
            seq,
            body: BotLiveEventBody::Partial(Some(text.to_owned())),
        }
    }

    pub fn snapshot(snapshot: BotLiveSnapshot) -> Self {
        Self {
            bot_id: snapshot.bot_id.clone(),
            epoch: snapshot.epoch.clone(),
            seq: snapshot.seq,
            body: BotLiveEventBody::Snapshot(Box::new(snapshot)),
        }
    }
}

/// `applyBotLiveEvent`: null when the event cannot be applied (another epoch or a gap).
pub fn apply_bot_live_event(snapshot: &BotLiveSnapshot, event: &BotLiveEvent) -> Option<BotLiveSnapshot> {
    if event.bot_id != snapshot.bot_id {
        return Some(snapshot.clone());
    }
    if let BotLiveEventBody::Snapshot(next) = &event.body {
        return Some((**next).clone());
    }
    if event.epoch != snapshot.epoch {
        return None;
    }
    if event.seq <= snapshot.seq {
        return Some(snapshot.clone());
    }
    if event.seq != snapshot.seq + 1 {
        return None;
    }
    let mut next = snapshot.clone();
    next.seq = event.seq;
    match &event.body {
        BotLiveEventBody::Entry(entry) => {
            next.entries.retain(|existing| existing.id() != entry.id());
            next.entries.push(entry.clone());
        }
        BotLiveEventBody::Partial(text) => next.partial = text.clone(),
        BotLiveEventBody::State(state) => next.state = state.clone(),
        BotLiveEventBody::Activity(activity) => next.activity = activity.clone(),
        BotLiveEventBody::Snapshot(_) => {}
    }
    Some(next)
}

/// One recorded renderer-to-main call (`bots:live:subscribe` / `unsubscribe`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveCall {
    pub channel: String,
    pub args: Vec<String>,
}

impl LiveCall {
    pub fn subscribe(bot_id: &str) -> Self {
        Self { channel: "bots:live:subscribe".to_owned(), args: vec![bot_id.to_owned()] }
    }

    pub fn unsubscribe(bot_id: &str) -> Self {
        Self { channel: "bots:live:unsubscribe".to_owned(), args: vec![bot_id.to_owned()] }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LiveSubscribeReply {
    Ready(Result<BotLiveSnapshot, String>),
    Pending,
}

/// The IPC host behind `useBotLive`. Subscribes may answer at once or settle later through
/// [`BotLiveRuntime::complete_pending`]; every call is recorded in order.
pub trait BotLiveHost {
    fn subscribe(&mut self, bot_id: &str) -> LiveSubscribeReply;
    fn unsubscribe(&mut self, bot_id: &str);
}

/// A host that answers every subscribe with an idle snapshot (for hosts without a live feed).
pub struct EmptyLiveHost;

impl BotLiveHost for EmptyLiveHost {
    fn subscribe(&mut self, bot_id: &str) -> LiveSubscribeReply {
        LiveSubscribeReply::Ready(Ok(BotLiveSnapshot::idle(bot_id)))
    }

    fn unsubscribe(&mut self, _bot_id: &str) {}
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveState {
    pub snapshot: Option<BotLiveSnapshot>,
    pub failed: bool,
    pub stale: bool,
}

type LiveListener = Rc<dyn Fn(&LiveState)>;

struct LiveRun {
    id: u64,
    current: Option<BotLiveSnapshot>,
    buffered: Vec<BotLiveEvent>,
    shown: bool,
    retries: u32,
    latest_request: u64,
    kept: Option<BotLiveSnapshot>,
    retry_timer: Option<u64>,
}

struct LiveStore {
    state: LiveState,
    listeners: HashMap<u64, LiveListener>,
    run: Option<LiveRun>,
}

struct PendingSubscribe {
    bot_id: String,
    run_id: u64,
    request: u64,
}

struct RetryTimer {
    id: u64,
    bot_id: String,
    run_id: u64,
    request: u64,
    due: f64,
}

enum Microtask {
    MaybeRelease(String),
}

struct LiveInner {
    host: Box<dyn BotLiveHost>,
    calls: Vec<LiveCall>,
    stores: HashMap<String, LiveStore>,
    remembered: Vec<(String, BotLiveSnapshot)>,
    pending: HashMap<u64, PendingSubscribe>,
    pending_order: Vec<u64>,
    timers: Vec<RetryTimer>,
    microtasks: Vec<Microtask>,
    now_ms: f64,
    next_id: u64,
}

const REMEMBERED_VIEWS: usize = 8;
const MAX_RESUBSCRIBE_RETRIES: u32 = 3;
const RESUBSCRIBE_DELAY_MS: f64 = 500.0;

impl LiveInner {
    fn alloc_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn remembered_state(&self, bot_id: &str) -> LiveState {
        match self.remembered.iter().find(|(id, _)| id == bot_id) {
            Some((_, view)) => LiveState { snapshot: Some(view.clone()), failed: false, stale: true },
            None => LiveState::default(),
        }
    }

    fn remember(&mut self, snapshot: &BotLiveSnapshot) {
        let bot_id = snapshot.bot_id.clone();
        self.remembered.retain(|(id, _)| id != &bot_id);
        self.remembered.push((bot_id, snapshot.clone()));
        while self.remembered.len() > REMEMBERED_VIEWS {
            self.remembered.remove(0);
        }
    }

    fn ensure_store(&mut self, bot_id: &str) {
        if self.stores.contains_key(bot_id) {
            return;
        }
        let state = self.remembered_state(bot_id);
        self.stores.insert(bot_id.to_owned(), LiveStore { state, listeners: HashMap::new(), run: None });
    }

    fn notify(&mut self, bot_id: &str, next: LiveState) {
        let listeners: Vec<LiveListener> = {
            let Some(store) = self.stores.get_mut(bot_id) else { return };
            store.state = next.clone();
            store.listeners.values().cloned().collect()
        };
        for listener in listeners {
            listener(&next);
        }
    }

    fn subscribe_listener(&mut self, bot_id: &str, listener: LiveListener) -> u64 {
        self.ensure_store(bot_id);
        let id = self.alloc_id();
        let (state, needs_start, needs_restart) = {
            let Some(store) = self.stores.get_mut(bot_id) else { return id };
            store.listeners.insert(id, listener);
            let needs_start = store.run.is_none();
            let needs_restart = store.run.is_some() && store.state.failed;
            (store.state.clone(), needs_start, needs_restart)
        };
        let _ignored = state;
        if needs_start {
            self.start_store(bot_id, None);
        } else if needs_restart {
            self.restart_store(bot_id, true, true);
        }
        id
    }

    fn unsubscribe_listener(&mut self, bot_id: &str, listener_id: u64) {
        let empty = {
            let Some(store) = self.stores.get_mut(bot_id) else { return };
            store.listeners.remove(&listener_id);
            store.listeners.is_empty()
        };
        if empty {
            self.microtasks.push(Microtask::MaybeRelease(bot_id.to_owned()));
        }
    }

    fn stop_store(&mut self, bot_id: &str) {
        let stopped_run = {
            let Some(store) = self.stores.get_mut(bot_id) else { return };
            let run = store.run.take();
            store.state = LiveState::default();
            run
        };
        if let Some(run) = stopped_run {
            self.timers.retain(|timer| !(timer.bot_id == bot_id && timer.run_id == run.id));
            self.pending.retain(|_, p| !(p.bot_id == bot_id && p.run_id == run.id));
            let _ignored = run;
            self.calls.push(LiveCall::unsubscribe(bot_id));
            self.host.unsubscribe(bot_id);
        }
    }

    fn start_store(&mut self, bot_id: &str, kept: Option<BotLiveSnapshot>) {
        let run_id = self.alloc_id();
        {
            let Some(store) = self.stores.get_mut(bot_id) else { return };
            store.run = Some(LiveRun {
                id: run_id,
                current: None,
                buffered: Vec::new(),
                shown: false,
                retries: 0,
                latest_request: 0,
                kept,
                retry_timer: None,
            });
        }
        self.subscribe_request(bot_id, run_id);
    }

    fn restart_store(&mut self, bot_id: &str, keep_view: bool, flag_failed: bool) {
        let kept = if keep_view { self.stores.get(bot_id).and_then(|s| s.state.snapshot.clone()) } else { None };
        self.stop_store(bot_id);
        let next = if let Some(kept) = &kept {
            LiveState { snapshot: Some(kept.clone()), failed: flag_failed, stale: true }
        } else {
            let state = self.remembered_state(bot_id);
            state
        };
        self.notify(bot_id, next);
        self.start_store(bot_id, kept);
    }

    fn subscribe_request(&mut self, bot_id: &str, run_id: u64) {
        let request = {
            let Some(store) = self.stores.get_mut(bot_id) else { return };
            let Some(run) = store.run.as_mut() else { return };
            if run.id != run_id {
                return;
            }
            run.latest_request += 1;
            run.current = None;
            run.buffered.clear();
            run.latest_request
        };
        self.calls.push(LiveCall::subscribe(bot_id));
        match self.host.subscribe(bot_id) {
            LiveSubscribeReply::Ready(result) => {
                self.handle_subscribe_result(bot_id, run_id, request, result);
            }
            LiveSubscribeReply::Pending => {
                let token = self.alloc_id();
                self.pending.insert(token, PendingSubscribe { bot_id: bot_id.to_owned(), run_id, request });
                self.pending_order.push(token);
            }
        }
    }

    fn handle_subscribe_result(
        &mut self,
        bot_id: &str,
        run_id: u64,
        request: u64,
        result: Result<BotLiveSnapshot, String>,
    ) {
        let valid = self
            .stores
            .get(bot_id)
            .and_then(|s| s.run.as_ref())
            .is_some_and(|run| run.id == run_id && run.latest_request == request);
        if !valid {
            return;
        }
        match result {
            Ok(initial) => {
                let buffered = {
                    let Some(store) = self.stores.get_mut(bot_id) else { return };
                    let Some(run) = store.run.as_mut() else { return };
                    std::mem::take(&mut run.buffered)
                };
                let mut view: Option<BotLiveSnapshot> = Some(initial);
                for event in buffered {
                    let Some(current) = view.take() else { break };
                    view = apply_bot_live_event(&current, &event);
                }
                match view {
                    Some(snapshot) => self.accept(bot_id, run_id, snapshot),
                    None => self.subscribe_request(bot_id, run_id),
                }
            }
            Err(_) => {
                let (shown, kept, retries, snapshot_before) = {
                    let Some(store) = self.stores.get_mut(bot_id) else { return };
                    let Some(run) = store.run.as_mut() else { return };
                    if run.id != run_id || run.latest_request != request {
                        return;
                    }
                    run.buffered.clear();
                    (run.shown, run.kept.clone(), run.retries, store.state.snapshot.clone())
                };
                if !shown {
                    let snapshot = kept.or(snapshot_before);
                    self.notify(bot_id, LiveState { snapshot, failed: true, stale: true });
                    return;
                }
                if retries < MAX_RESUBSCRIBE_RETRIES {
                    let next_retries = retries + 1;
                    let due = self.now_ms + RESUBSCRIBE_DELAY_MS * f64::from(next_retries);
                    let timer_id = self.alloc_id();
                    {
                        let Some(store) = self.stores.get_mut(bot_id) else { return };
                        let Some(run) = store.run.as_mut() else { return };
                        run.retries = next_retries;
                        run.retry_timer = Some(timer_id);
                    }
                    self.timers.push(RetryTimer { id: timer_id, bot_id: bot_id.to_owned(), run_id, request, due });
                } else {
                    let snapshot = self.stores.get(bot_id).and_then(|s| s.state.snapshot.clone());
                    self.notify(bot_id, LiveState { snapshot, failed: true, stale: true });
                }
            }
        }
    }

    fn accept(&mut self, bot_id: &str, run_id: u64, snapshot: BotLiveSnapshot) {
        {
            let Some(store) = self.stores.get_mut(bot_id) else { return };
            let Some(run) = store.run.as_mut() else { return };
            if run.id != run_id {
                return;
            }
            run.current = Some(snapshot.clone());
            run.shown = true;
            run.retries = 0;
            run.retry_timer = None;
        }
        self.remember(&snapshot);
        let bot = snapshot.bot_id.clone();
        let _ignored = bot;
        self.notify(bot_id, LiveState { snapshot: Some(snapshot), failed: false, stale: false });
    }

    fn handle_event(&mut self, event: BotLiveEvent) {
        let bot_id = event.bot_id.clone();
        if !self.stores.contains_key(&bot_id) {
            return;
        }
        let (active, has_current, run_id) = {
            let Some(store) = self.stores.get(&bot_id) else { return };
            let Some(run) = store.run.as_ref() else { return };
            (true, run.current.is_some(), run.id)
        };
        if !active {
            return;
        }
        if let BotLiveEventBody::Snapshot(snapshot) = &event.body {
            let snapshot = (**snapshot).clone();
            {
                let Some(store) = self.stores.get_mut(&bot_id) else { return };
                let Some(run) = store.run.as_mut() else { return };
                run.latest_request += 1;
                run.current = None;
            }
            self.accept(&bot_id, run_id, snapshot);
            return;
        }
        if !has_current {
            if let Some(store) = self.stores.get_mut(&bot_id)
                && let Some(run) = store.run.as_mut()
            {
                run.buffered.push(event);
            }
            return;
        }
        let current = self.stores.get(&bot_id).and_then(|s| s.run.as_ref()).and_then(|run| run.current.clone());
        let Some(current) = current else {
            if let Some(store) = self.stores.get_mut(&bot_id)
                && let Some(run) = store.run.as_mut()
            {
                run.buffered.push(event);
            }
            return;
        };
        match apply_bot_live_event(&current, &event) {
            None => self.subscribe_request(&bot_id, run_id),
            Some(next) if next != current => self.accept(&bot_id, run_id, next),
            Some(_) => {}
        }
    }

    fn reload_store(&mut self, bot_id: &str) {
        let has_run = self.stores.get(bot_id).and_then(|s| s.run.as_ref()).is_some();
        if has_run {
            self.restart_store(bot_id, true, false);
        }
    }

    fn maybe_release(&mut self, bot_id: &str) {
        let should_stop =
            self.stores.get(bot_id).is_some_and(|store| store.listeners.is_empty() && store.run.is_some());
        if !should_stop {
            return;
        }
        self.stop_store(bot_id);
        self.stores.remove(bot_id);
    }

    fn advance_time(&mut self, ms: f64) {
        self.now_ms += ms;
        loop {
            let due_index = self
                .timers
                .iter()
                .enumerate()
                .filter(|(_, timer)| timer.due <= self.now_ms && timer.id != 0)
                .min_by(|(_, a), (_, b)| a.due.partial_cmp(&b.due).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(index, _)| index);
            let Some(index) = due_index else { break };
            let timer = self.timers.remove(index);
            let valid = self.stores.get(&timer.bot_id).and_then(|s| s.run.as_ref()).is_some_and(|run| {
                run.id == timer.run_id && run.latest_request == timer.request && run.retry_timer == Some(timer.id)
            });
            if !valid {
                continue;
            }
            if let Some(store) = self.stores.get_mut(&timer.bot_id)
                && let Some(run) = store.run.as_mut()
            {
                run.retry_timer = None;
            }
            self.subscribe_request(&timer.bot_id, timer.run_id);
        }
    }
}

/// The production manager behind `useBotLive`: one shared store per Bot, remembered views,
/// explicit timers (advanced by [`Self::tick`]) and microtask-settled releases.
pub struct BotLiveRuntime {
    inner: Rc<RefCell<LiveInner>>,
}

impl BotLiveRuntime {
    pub fn new(host: Box<dyn BotLiveHost>) -> Self {
        Self {
            inner: Rc::new(RefCell::new(LiveInner {
                host,
                calls: Vec::new(),
                stores: HashMap::new(),
                remembered: Vec::new(),
                pending: HashMap::new(),
                pending_order: Vec::new(),
                timers: Vec::new(),
                microtasks: Vec::new(),
                now_ms: 0.0,
                next_id: 0,
            })),
        }
    }

    /// A live view handle for `bot_id` (pass `None` for no Bot: never subscribes).
    pub fn use_live(&self, bot_id: Option<&str>) -> LiveConsumer {
        LiveConsumer::new(Rc::clone(&self.inner), bot_id.map(str::to_owned))
    }

    pub fn emit_event(&self, event: BotLiveEvent) {
        self.inner.borrow_mut().handle_event(event);
    }

    /// Answers the oldest (or a specific) pending subscribe request.
    pub fn pending_tokens(&self) -> Vec<u64> {
        self.inner.borrow().pending_order.clone()
    }

    pub fn last_pending_token(&self) -> Option<u64> {
        self.inner.borrow().pending_order.last().copied()
    }

    pub fn complete_pending(&self, token: u64, result: Result<BotLiveSnapshot, String>) -> bool {
        let pending = {
            let mut inner = self.inner.borrow_mut();
            let Some(pending) = inner.pending.remove(&token) else { return false };
            inner.pending_order.retain(|t| *t != token);
            pending
        };
        self.inner.borrow_mut().handle_subscribe_result(&pending.bot_id, pending.run_id, pending.request, result);
        true
    }

    /// Runs queued microtasks (React settles cleanups after the commit).
    pub fn flush_microtasks(&self) {
        loop {
            let next = {
                let mut inner = self.inner.borrow_mut();
                if inner.microtasks.is_empty() { None } else { Some(inner.microtasks.remove(0)) }
            };
            match next {
                None => break,
                Some(Microtask::MaybeRelease(bot_id)) => {
                    self.inner.borrow_mut().maybe_release(&bot_id);
                }
            }
        }
    }

    /// Advances the explicit retry clock by `ms`, firing due re-subscribe timers.
    pub fn tick(&self, ms: f64) {
        self.inner.borrow_mut().advance_time(ms);
        self.flush_microtasks();
    }

    pub fn calls(&self) -> Vec<LiveCall> {
        self.inner.borrow().calls.clone()
    }

    pub fn calls_with_channel(&self, channel: &str) -> usize {
        self.inner.borrow().calls.iter().filter(|call| call.channel == channel).count()
    }

    pub fn live_channel_calls(&self) -> Vec<String> {
        self.inner
            .borrow()
            .calls
            .iter()
            .filter(|call| call.channel.starts_with("bots:live:"))
            .map(|call| format!("{}:{}", call.channel, call.args.first().map(String::as_str).unwrap_or("")))
            .collect()
    }

    pub fn forget_view(&self, bot_id: &str) {
        self.inner.borrow_mut().remembered.retain(|(id, _)| id != bot_id);
    }

    pub fn reset_remembered_views(&self) {
        self.inner.borrow_mut().remembered.clear();
    }

    pub fn remembered_count(&self) -> usize {
        self.inner.borrow().remembered.len()
    }
}

/// `useBotLive(botId)`'s view and subscription lifetime. Dropping it runs the hook cleanup.
pub struct LiveConsumer {
    inner: Rc<RefCell<LiveInner>>,
    bot_id: Option<String>,
    listener_id: Option<u64>,
    view: Rc<RefCell<LiveState>>,
}

impl LiveConsumer {
    fn new(inner: Rc<RefCell<LiveInner>>, bot_id: Option<String>) -> Self {
        let view = Rc::new(RefCell::new(LiveState::default()));
        let mut consumer = Self { inner, bot_id: None, listener_id: None, view };
        if let Some(bot_id) = bot_id {
            consumer.connect(Some(bot_id));
        }
        consumer
    }

    fn connect(&mut self, bot_id: Option<String>) {
        self.disconnect();
        let Some(bot_id) = bot_id else {
            self.bot_id = None;
            *self.view.borrow_mut() = LiveState::default();
            return;
        };
        let view_slot = Rc::clone(&self.view);
        let listener: LiveListener = Rc::new(move |state: &LiveState| {
            *view_slot.borrow_mut() = state.clone();
        });
        let (listener_id, state) = {
            let mut inner = self.inner.borrow_mut();
            inner.ensure_store(&bot_id);
            let initial = inner.stores.get(&bot_id).map(|s| s.state.clone()).unwrap_or_default();
            *self.view.borrow_mut() = initial.clone();
            let id = inner.subscribe_listener(&bot_id, listener);
            // subscribe_listener may have restarted the store; read the current state after.
            let current = inner.stores.get(&bot_id).map(|s| s.state.clone()).unwrap_or_default();
            *self.view.borrow_mut() = current;
            (id, initial)
        };
        let _ignored = state;
        self.bot_id = Some(bot_id);
        self.listener_id = Some(listener_id);
    }

    fn disconnect(&mut self) {
        if let (Some(bot_id), Some(listener_id)) = (self.bot_id.take(), self.listener_id.take()) {
            self.inner.borrow_mut().unsubscribe_listener(&bot_id, listener_id);
        }
    }

    /// The React hook's botId prop change: cleanup the old store, subscribe to the new one in
    /// the same commit. A different Bot's store starts with its own state, never the old view.
    pub fn set_bot(&mut self, bot_id: Option<&str>) {
        self.connect(bot_id.map(str::to_owned));
    }

    pub fn bot_id(&self) -> Option<&str> {
        self.bot_id.as_deref()
    }

    pub fn view(&self) -> LiveState {
        self.view.borrow().clone()
    }

    pub fn snapshot(&self) -> Option<BotLiveSnapshot> {
        self.view.borrow().snapshot.clone()
    }

    pub fn failed(&self) -> bool {
        self.view.borrow().failed
    }

    pub fn stale(&self) -> bool {
        self.view.borrow().stale
    }

    /// `reload`: re-subscribe keeping the view on screen, marked stale.
    pub fn reload(&self) {
        if let Some(bot_id) = &self.bot_id {
            self.inner.borrow_mut().reload_store(bot_id);
            if let Some(state) = self.inner.borrow().stores.get(bot_id).map(|s| s.state.clone()) {
                *self.view.borrow_mut() = state;
            }
        }
    }

    pub fn unmount(&mut self) {
        self.disconnect();
        self.bot_id = None;
    }
}

impl Drop for LiveConsumer {
    fn drop(&mut self) {
        self.disconnect();
    }
}

// ---------------------------------------------------------------------------------------------
// Library classification, text matching and chronological sections
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceFileKind {
    File,
    Directory,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceFileEntry {
    pub path: String,
    pub name: String,
    pub parent_path: String,
    pub kind: WorkspaceFileKind,
    pub modified_at: Option<f64>,
    pub depth: Option<u32>,
}

impl WorkspaceFileEntry {
    pub fn file(path: &str, name: &str, modified_at: Option<f64>) -> Self {
        let parent_path = path.rsplit_once('/').map(|(p, _)| p.to_owned()).unwrap_or_default();
        let depth = if parent_path.is_empty() { 0 } else { parent_path.matches('/').count() as u32 + 1 };
        Self {
            path: path.to_owned(),
            name: name.to_owned(),
            parent_path,
            kind: WorkspaceFileKind::File,
            modified_at,
            depth: Some(depth),
        }
    }

    pub fn in_dir(path: &str, name: &str, parent: &str, depth: u32, modified_at: Option<f64>) -> Self {
        Self {
            path: path.to_owned(),
            name: name.to_owned(),
            parent_path: parent.to_owned(),
            kind: WorkspaceFileKind::File,
            modified_at,
            depth: Some(depth),
        }
    }

    pub fn directory(path: &str, name: &str, parent: &str, depth: u32) -> Self {
        Self {
            path: path.to_owned(),
            name: name.to_owned(),
            parent_path: parent.to_owned(),
            kind: WorkspaceFileKind::Directory,
            modified_at: None,
            depth: Some(depth),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct WorkspaceFileIndex {
    pub entries: Vec<WorkspaceFileEntry>,
    pub truncated: bool,
    pub skipped_directories: usize,
    pub root_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceFileDocument {
    pub path: String,
    pub content: String,
    pub size: Option<f64>,
    pub modified_at: Option<f64>,
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceImageDocument {
    pub path: String,
    pub mime_type: String,
    pub data: Vec<u8>,
    pub size: f64,
    pub modified_at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotLibraryFilter {
    All,
    Media,
    Files,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotLibraryFileKind {
    Media,
    Archive,
    Spreadsheet,
    Code,
    Document,
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotLibraryBucketId {
    Today,
    ThisWeek,
    Older,
}

impl BotLibraryBucketId {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::ThisWeek => "This week",
            Self::Older => "Older",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotLibraryPreviewMode {
    Text,
    Image,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotLibraryItem {
    pub entry: WorkspaceFileEntry,
    pub display_name: String,
    pub kind: BotLibraryFileKind,
    pub ranges: Vec<MatchRange>,
    pub show_parent_path: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotLibrarySection {
    pub id: BotLibraryBucketId,
    pub label: &'static str,
    pub items: Vec<BotLibraryItem>,
}

fn extension_of(filename: &str) -> String {
    match filename.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < filename.len() => filename[dot + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

const MEDIA_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "avif", "svg", "heic", "heif", "bmp", "ico", "tif", "tiff", "mp4", "mov",
    "webm", "mkv", "avi", "m4v", "mp3", "wav", "m4a", "ogg", "flac", "aac",
];
const ARCHIVE_EXTENSIONS: &[&str] = &["zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "dmg"];
const SPREADSHEET_EXTENSIONS: &[&str] = &["csv", "tsv", "xls", "xlsx", "numbers", "ods"];
const CODE_EXTENSIONS: &[&str] = &[
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "rb", "go", "rs", "swift", "kt", "java", "c", "h", "cpp", "hpp",
    "cs", "sh", "zsh", "bash", "html", "css", "scss", "json", "yaml", "yml", "toml", "xml", "sql",
];
const DOCUMENT_EXTENSIONS: &[&str] = &["md", "mdx", "txt", "pdf", "doc", "docx", "rtf", "pages", "odt", "log"];
const PREVIEWABLE_IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];
const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "webm", "mkv", "avi", "m4v"];
const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "m4a", "ogg", "flac", "aac"];
const NON_TEXT_BINARY_EXTENSIONS: &[&str] = &[
    "avif", "heic", "heif", "ico", "tif", "tiff", "mp4", "mov", "webm", "mkv", "avi", "m4v", "mp3", "wav", "m4a",
    "ogg", "flac", "aac", "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "dmg", "xls", "xlsx", "numbers", "ods",
    "pdf", "doc", "docx", "pages", "odt", "exe", "dll", "so", "dylib", "wasm", "bin", "db", "sqlite", "sqlite3", "pkg",
    "deb", "rpm", "appimage", "iso", "woff", "woff2", "ttf", "otf", "eot",
];

pub fn classify_library_file(filename: &str) -> BotLibraryFileKind {
    let ext = extension_of(filename);
    if ext.is_empty() {
        return BotLibraryFileKind::File;
    }
    if MEDIA_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Media
    } else if ARCHIVE_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Archive
    } else if SPREADSHEET_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Spreadsheet
    } else if CODE_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Code
    } else if DOCUMENT_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Document
    } else {
        BotLibraryFileKind::File
    }
}

pub fn is_media_library_file(filename: &str) -> bool {
    classify_library_file(filename) == BotLibraryFileKind::Media
}

pub fn library_file_preview_mode(filename: &str) -> BotLibraryPreviewMode {
    let ext = extension_of(filename);
    if ext.is_empty() {
        return BotLibraryPreviewMode::Text;
    }
    if PREVIEWABLE_IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryPreviewMode::Image
    } else if NON_TEXT_BINARY_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryPreviewMode::Unavailable
    } else {
        BotLibraryPreviewMode::Text
    }
}

pub fn library_unavailable_preview_message(filename: &str) -> String {
    let ext = extension_of(filename);
    if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        "Video preview isn’t available here.".to_owned()
    } else if AUDIO_EXTENSIONS.contains(&ext.as_str()) {
        "Audio preview isn’t available here.".to_owned()
    } else if ARCHIVE_EXTENSIONS.contains(&ext.as_str()) {
        "Archive preview isn’t available here.".to_owned()
    } else {
        "Preview isn’t available for this file type.".to_owned()
    }
}

/// `String.prototype.normalize("NFC")`: macOS leaves filenames decomposed.
pub fn nfc(input: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(input).into_owned()
}

fn bucket_for(modified_at: Option<f64>, start_of_today: f64, seven_days_ago: f64) -> BotLibraryBucketId {
    match modified_at {
        None => BotLibraryBucketId::Older,
        Some(value) if !value.is_finite() => BotLibraryBucketId::Older,
        Some(value) if value >= start_of_today => BotLibraryBucketId::Today,
        Some(value) if value >= seven_days_ago => BotLibraryBucketId::ThisWeek,
        Some(_) => BotLibraryBucketId::Older,
    }
}

/// `buildLibrarySections`: filter, rank, group into Today / This week / Older.
pub fn build_library_sections(
    entries: &[WorkspaceFileEntry],
    filter: BotLibraryFilter,
    query: &str,
    now_ms: Option<f64>,
) -> Vec<BotLibrarySection> {
    let files: Vec<&WorkspaceFileEntry> =
        entries.iter().filter(|entry| entry.kind == WorkspaceFileKind::File).collect();
    let normalized_names: Vec<String> = files.iter().map(|entry| nfc(&entry.name)).collect();
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for name in &normalized_names {
        *name_counts.entry(name.clone()).or_insert(0) += 1;
    }
    let trimmed_query = query.trim();
    let mut matched: Vec<(BotLibraryItem, u32, usize)> = Vec::new();
    for (index, entry) in files.iter().enumerate() {
        let display_name = normalized_names[index].clone();
        let kind = classify_library_file(&display_name);
        if filter == BotLibraryFilter::Media && kind != BotLibraryFileKind::Media {
            continue;
        }
        if filter == BotLibraryFilter::Files && kind == BotLibraryFileKind::Media {
            continue;
        }
        let show_parent_path =
            !entry.parent_path.is_empty() && name_counts.get(&display_name).copied().unwrap_or(0) > 1;
        if trimmed_query.is_empty() {
            matched.push((
                BotLibraryItem { entry: (*entry).clone(), display_name, kind, ranges: Vec::new(), show_parent_path },
                0,
                index,
            ));
            continue;
        }
        let parent_keyword: Vec<String> =
            if entry.parent_path.is_empty() { Vec::new() } else { vec![nfc(&entry.parent_path)] };
        let Some(result) =
            match_item(&display_name, &parent_keyword.iter().map(String::as_str).collect::<Vec<_>>(), trimmed_query)
        else {
            continue;
        };
        matched.push((
            BotLibraryItem { entry: (*entry).clone(), display_name, kind, ranges: result.ranges, show_parent_path },
            result.score,
            index,
        ));
    }
    if !trimmed_query.is_empty() {
        matched.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    } else {
        matched.sort_by(|a, b| {
            let a_raw = a.0.entry.modified_at;
            let b_raw = b.0.entry.modified_at;
            let a_time = a_raw.filter(|v| v.is_finite());
            let b_time = b_raw.filter(|v| v.is_finite());
            match (a_time, b_time) {
                (Some(at), Some(bt)) if at != bt => bt.partial_cmp(&at).unwrap_or(std::cmp::Ordering::Equal),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                _ => a.2.cmp(&b.2),
            }
        });
    }
    let now = now_ms.unwrap_or(0.0);
    let day_ms = 86_400_000.0;
    let start_of_today = (now / day_ms).floor() * day_ms;
    let seven_days_ago = start_of_today - 6.0 * day_ms;
    let mut grouped: HashMap<BotLibraryBucketId, Vec<BotLibraryItem>> = HashMap::new();
    for (item, _, _) in matched {
        let bucket = bucket_for(item.entry.modified_at, start_of_today, seven_days_ago);
        grouped.entry(bucket).or_default().push(item);
    }
    [BotLibraryBucketId::Today, BotLibraryBucketId::ThisWeek, BotLibraryBucketId::Older]
        .into_iter()
        .filter_map(|id| {
            let items = grouped.remove(&id)?;
            if items.is_empty() { None } else { Some(BotLibrarySection { id, label: id.label(), items }) }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Activity log and step rows
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotRecapStepStatus {
    Ok,
    Failed,
    Blocked,
    Stopped,
    Running,
}

impl BotRecapStepStatus {
    fn from_result(status: ToolResultStatus) -> Self {
        match status {
            ToolResultStatus::Ok => Self::Ok,
            ToolResultStatus::Failed => Self::Failed,
            ToolResultStatus::Blocked => Self::Blocked,
            ToolResultStatus::Stopped => Self::Stopped,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotRecapStep {
    pub id: String,
    pub kind: BotToolPhase,
    pub label: String,
    pub detail: Option<String>,
    pub app: Option<String>,
    pub status: BotRecapStepStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotStepLine {
    pub text: String,
    pub detail: Option<String>,
    pub tone: &'static str,
    pub active: bool,
}

pub fn bot_step_from_call(call: &BotTranscriptToolCall) -> BotRecapStep {
    BotRecapStep {
        id: call.id.clone(),
        kind: call.kind,
        label: call.label.clone(),
        detail: call.detail.clone(),
        app: call.app.clone(),
        status: BotRecapStepStatus::Running,
    }
}

pub fn bot_settle_steps(steps: &[BotRecapStep], cut_short: bool) -> Vec<BotRecapStep> {
    let unfinished = if cut_short { BotRecapStepStatus::Stopped } else { BotRecapStepStatus::Failed };
    steps
        .iter()
        .map(|step| {
            if step.status == BotRecapStepStatus::Running {
                BotRecapStep { status: unfinished.clone(), ..step.clone() }
            } else {
                step.clone()
            }
        })
        .collect()
}

pub fn bot_step_line(step: &BotRecapStep) -> BotStepLine {
    let detail = step.detail.clone();
    match step.status {
        BotRecapStepStatus::Running => BotStepLine {
            text: bot_phase_word(step.kind.activity_phase(), step.app.as_deref()),
            detail,
            tone: "normal",
            active: true,
        },
        BotRecapStepStatus::Failed => BotStepLine {
            text: format!("Couldn’t {}", bot_step_infinitive(step.kind, step.app.as_deref())),
            detail,
            tone: "error",
            active: false,
        },
        BotRecapStepStatus::Blocked => BotStepLine {
            text: format!("Blocked: {}", bot_step_infinitive(step.kind, step.app.as_deref())),
            detail,
            tone: "warning",
            active: false,
        },
        BotRecapStepStatus::Stopped => BotStepLine {
            text: format!("Stopped: {}", bot_step_infinitive(step.kind, step.app.as_deref())),
            detail,
            tone: "normal",
            active: false,
        },
        BotRecapStepStatus::Ok => BotStepLine { text: step.label.clone(), detail, tone: "normal", active: false },
    }
}

/// The visible text of a step row (`BotStepRow`): label and ` · detail`.
pub fn bot_step_row_text(step: &BotRecapStep) -> String {
    let line = bot_step_line(step);
    match line.detail {
        Some(detail) if !detail.is_empty() => format!("{} · {detail}", line.text),
        _ => line.text,
    }
}

pub struct BotTurn {
    pub start: BotTranscriptEntry,
    pub start_at: Option<i64>,
    pub last_at: Option<i64>,
    pub steps: Vec<BotRecapStep>,
    pub stopped: bool,
    pub interrupted: bool,
}

/// `walkBotTurns`: returns each turn with whether it is still live at the transcript end.
pub fn walk_bot_turns(entries: &[BotTranscriptEntry], running: bool) -> Vec<(BotTurn, bool)> {
    let mut turns: Vec<(BotTurn, bool)> = Vec::new();
    let mut current: Option<BotTurn> = None;
    let mut by_call: HashMap<String, usize> = HashMap::new();

    fn finish(turns: &mut Vec<(BotTurn, bool)>, turn: Option<BotTurn>, live: bool) {
        if let Some(turn) = turn {
            turns.push((turn, live));
        }
    }

    fn begin(turns: &mut Vec<(BotTurn, bool)>, current: &mut Option<BotTurn>, entry: &BotTranscriptEntry) {
        if let Some(turn) = current.take() {
            turns.push((turn, false));
        }
        let at = entry.at();
        *current = Some(BotTurn {
            start: entry.clone(),
            start_at: at,
            last_at: at,
            steps: Vec::new(),
            stopped: false,
            interrupted: false,
        });
    }

    let starts_turn = |entry: &BotTranscriptEntry| {
        matches!(
            entry,
            BotTranscriptEntry::User { .. }
                | BotTranscriptEntry::QuestionAnswer { .. }
                | BotTranscriptEntry::HandoffResult { .. }
                | BotTranscriptEntry::Routine { .. }
                | BotTranscriptEntry::BotMessage { .. }
        )
    };

    for entry in entries {
        if starts_turn(entry) {
            begin(&mut turns, &mut current, entry);
            by_call.clear();
        }
        match entry {
            BotTranscriptEntry::Assistant { tool_calls, stop_reason, at, .. } => {
                if current.is_none() {
                    begin(&mut turns, &mut current, entry);
                    by_call.clear();
                }
                if let Some(turn) = current.as_mut() {
                    if let Some(at) = at {
                        turn.last_at = Some(*at);
                    }
                    for call in tool_calls {
                        let step = bot_step_from_call(call);
                        let index = turn.steps.len();
                        turn.steps.push(step);
                        by_call.insert(call.id.clone(), index);
                    }
                    if *stop_reason == StopReason::Aborted {
                        turn.stopped = true;
                    } else if turn.stopped {
                        turn.stopped = false;
                        turn.interrupted = true;
                    }
                }
            }
            BotTranscriptEntry::ToolResult { tool_call_id, status, at, .. } => {
                if let Some(turn) = current.as_mut() {
                    if let Some(at) = at {
                        turn.last_at = Some(*at);
                    }
                    if let Some(index) = by_call.get(tool_call_id).copied()
                        && let Some(step) = turn.steps.get_mut(index)
                    {
                        step.status = BotRecapStepStatus::from_result(*status);
                    }
                    if *status == ToolResultStatus::Stopped {
                        turn.stopped = true;
                    }
                }
            }
            BotTranscriptEntry::Notice { notice, .. } => {
                if let Some(turn) = current.as_mut() {
                    if notice == "interrupted" {
                        turn.stopped = false;
                        turn.interrupted = true;
                    }
                }
                let turn = current.take();
                finish(&mut turns, turn, false);
                by_call.clear();
            }
            BotTranscriptEntry::FailedTurn { .. } => {
                if let Some(turn) = current.as_mut()
                    && turn.stopped
                {
                    turn.stopped = false;
                    turn.interrupted = true;
                }
            }
            _ => {}
        }
    }
    if let Some(turn) = current.take() {
        turns.push((turn, running));
    }
    turns
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotActivityReply {
    pub id: String,
    pub title: String,
    pub routine: bool,
    pub at: Option<i64>,
    pub steps: Vec<BotRecapStep>,
}

pub const BOT_ACTIVITY_TITLE_CHARS: usize = 60;

fn short_title(text: &str, fallback: &str) -> String {
    let start = text.trim_start();
    let scan = BOT_ACTIVITY_TITLE_CHARS * 4;
    let point_count = start.chars().count();
    let clipped = point_count > scan;
    let line: String = start.chars().take(scan).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return fallback.to_owned();
    }
    let points: Vec<char> = line.chars().collect();
    if points.len() <= BOT_ACTIVITY_TITLE_CHARS && !clipped {
        return line;
    }
    let head: String = points.into_iter().take(BOT_ACTIVITY_TITLE_CHARS - 1).collect();
    format!("{}…", head.trim_end())
}

fn reply_title(start: &BotTranscriptEntry) -> (String, bool) {
    match start {
        BotTranscriptEntry::User { text, image_count, .. } => {
            let photos = if *image_count == 1 { "Photo".to_owned() } else { format!("{image_count} photos") };
            let fallback = if *image_count > 0 { photos } else { "Message".to_owned() };
            (short_title(text, &fallback), false)
        }
        BotTranscriptEntry::QuestionAnswer { text, .. } => (short_title(text, "Answer"), false),
        BotTranscriptEntry::HandoffResult { .. } => ("Hand-off".to_owned(), false),
        BotTranscriptEntry::BotMessage { kind, bot_name, .. } => {
            let label = if kind == "request" {
                format!("Message to {bot_name}")
            } else {
                format!("Message from {}", if bot_name.is_empty() { "a Bot" } else { bot_name })
            };
            (short_title(&label, "Bot message"), false)
        }
        BotTranscriptEntry::Routine { label, .. } => (short_title(label, "Routine"), true),
        _ => ("Reply".to_owned(), false),
    }
}

pub fn bot_activity_log(entries: &[BotTranscriptEntry], running: bool) -> Vec<BotActivityReply> {
    let mut log: Vec<BotActivityReply> = Vec::new();
    for (turn, live) in walk_bot_turns(entries, running) {
        let steps: Vec<BotRecapStep> =
            turn.steps.iter().filter(|step| step.kind != BotToolPhase::Waiting).cloned().collect();
        if steps.is_empty() {
            continue;
        }
        let (title, routine) = reply_title(&turn.start);
        let steps = if live { steps } else { bot_settle_steps(&steps, turn.stopped || turn.interrupted) };
        log.push(BotActivityReply { id: turn.start.id().to_owned(), title, routine, at: turn.start_at, steps });
    }
    log.reverse();
    log
}

fn month_short(month: u32) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn format_time_12h(ms: i64) -> String {
    let day_ms = 86_400_000_i64;
    let ms_in_day = ms.rem_euclid(day_ms);
    let total_minutes = ms_in_day / 60_000;
    let hour24 = total_minutes / 60;
    let minute = total_minutes % 60;
    let suffix = if hour24 < 12 { "AM" } else { "PM" };
    let hour12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    format!("{hour12}:{minute:02} {suffix}")
}

/// `formatBotActivityWhen`: "Today, 6:41 PM", "Yesterday, 9:05 AM", "Oct 6, 7:00 PM"; "Earlier".
pub fn format_bot_activity_when(at: Option<i64>, now: i64) -> String {
    let Some(at) = at else { return "Earlier".to_owned() };
    let day_ms = 86_400_000_i64;
    let start_of_day = |timestamp: i64| timestamp.div_euclid(day_ms) * day_ms;
    let days = ((start_of_day(now) - start_of_day(at)) as f64 / day_ms as f64).round() as i64;
    let time = format_time_12h(at);
    if days <= 0 {
        return format!("Today, {time}");
    }
    if days == 1 {
        return format!("Yesterday, {time}");
    }
    let (_, month, day) = civil_from_days(at.div_euclid(day_ms));
    format!("{}, {time}", format!("{} {day}", month_short(month)))
}

// ---------------------------------------------------------------------------------------------
// Memory and routines
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotMemoryEntry {
    pub id: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BotMemoryStoreView {
    pub entries: Vec<BotMemoryEntry>,
    pub limit_chars: usize,
    pub over_budget: bool,
}

impl BotMemoryStoreView {
    pub fn new(entries: Vec<BotMemoryEntry>, limit_chars: usize) -> Self {
        Self { entries, limit_chars, over_budget: false }
    }

    pub fn used_chars(&self) -> usize {
        self.entries.iter().map(|entry| entry.text.chars().count()).sum()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotMemoryView {
    pub bot_id: String,
    pub revision: String,
    pub readable: bool,
    pub user: BotMemoryStoreView,
    pub memory: BotMemoryStoreView,
    pub updated_at: i64,
}

impl BotMemoryView {
    pub fn new(
        bot_id: &str,
        revision: &str,
        user_entries: Vec<BotMemoryEntry>,
        memory_entries: Vec<BotMemoryEntry>,
    ) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            revision: revision.to_owned(),
            readable: true,
            user: BotMemoryStoreView::new(user_entries, 1375),
            memory: BotMemoryStoreView::new(memory_entries, 2200),
            updated_at: 1,
        }
    }

    pub fn count(&self) -> usize {
        self.user.entries.len() + self.memory.entries.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotMemoryTarget {
    User,
    Memory,
}

impl BotMemoryTarget {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Memory => "memory",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotMemoryEdit {
    Replace { target: BotMemoryTarget, entry_id: String, text: String },
}

impl BotMemoryEdit {
    pub fn replace(target: BotMemoryTarget, entry_id: &str, text: &str) -> Self {
        Self::Replace { target, entry_id: entry_id.to_owned(), text: text.to_owned() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEditInput {
    pub bot_id: String,
    pub edit: BotMemoryEdit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryEditMenu {
    Closed,
    Open { entry_id: String },
}

/// Production memory view state for the panel's Memory sub-view.
pub struct MemoryPanelState {
    pub bot_id: String,
    pub bot_name: String,
    pub view: Option<BotMemoryView>,
    pub loading: bool,
    pub error: Option<String>,
    pub menu: MemoryEditMenu,
    pub editing: Option<MemoryEditDialog>,
    pub edits: Vec<MemoryEditInput>,
}

pub struct MemoryEditDialog {
    pub entry_id: String,
    pub target: BotMemoryTarget,
    pub draft: TextEdit,
}

impl MemoryPanelState {
    pub fn new(bot_id: &str, bot_name: &str) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            bot_name: bot_name.to_owned(),
            view: None,
            loading: false,
            error: None,
            menu: MemoryEditMenu::Closed,
            editing: None,
            edits: Vec::new(),
        }
    }

    pub fn load(&mut self, view: BotMemoryView) {
        self.view = Some(view);
        self.loading = false;
        self.error = None;
    }

    pub fn open_options(&mut self, entry_id: &str) {
        self.menu = MemoryEditMenu::Open { entry_id: entry_id.to_owned() };
    }

    /// Choosing Edit in the entry's menu opens the Edit memory dialog with its text.
    pub fn choose_edit(&mut self) -> bool {
        let MemoryEditMenu::Open { entry_id } = &self.menu else { return false };
        let Some(view) = &self.view else { return false };
        let Some((target, entry)) =
            [(BotMemoryTarget::User, &view.user), (BotMemoryTarget::Memory, &view.memory)].into_iter().find_map(
                |(target, store)| store.entries.iter().find(|entry| entry.id == *entry_id).map(|entry| (target, entry)),
            )
        else {
            return false;
        };
        self.editing = Some(MemoryEditDialog { entry_id: entry.id.clone(), target, draft: TextEdit::new(&entry.text) });
        self.menu = MemoryEditMenu::Closed;
        true
    }

    pub fn set_edit_text(&mut self, text: &str) {
        if let Some(editing) = &mut self.editing {
            editing.draft = TextEdit::new(text);
        }
    }

    /// Saves the dialog's draft, sending the production edit input through `host`.
    pub fn save_edit(&mut self, host: &mut dyn BotMemoryHost) -> bool {
        let Some(editing) = self.editing.take() else { return false };
        let text = editing.draft.text.clone();
        let input = MemoryEditInput {
            bot_id: self.bot_id.clone(),
            edit: BotMemoryEdit::replace(editing.target, &editing.entry_id, &text),
        };
        self.edits.push(input.clone());
        match host.memory_edit(input) {
            Ok(view) => {
                self.load(view);
                true
            }
            Err(message) => {
                self.error = Some(message);
                false
            }
        }
    }

    pub fn cancel_edit(&mut self) {
        self.editing = None;
    }

    /// Applies the dialog's draft to the shown view locally (the view's Save without a host).
    pub fn apply_draft_to_view(&mut self) -> bool {
        let Some(editing) = self.editing.take() else { return false };
        let text = editing.draft.text.clone();
        let Some(view) = &mut self.view else { return false };
        let stores = match editing.target {
            BotMemoryTarget::User => [&mut view.user],
            BotMemoryTarget::Memory => [&mut view.memory],
        };
        for store in stores {
            if let Some(entry) = store.entries.iter_mut().find(|entry| entry.id == editing.entry_id) {
                entry.text = text;
                return true;
            }
        }
        false
    }
}

pub trait BotMemoryHost {
    fn memory_edit(&mut self, input: MemoryEditInput) -> Result<BotMemoryView, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotRoutineSchedule {
    pub kind: String,
    pub days: Vec<u32>,
    pub time: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotRoutine {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub schedule: BotRoutineSchedule,
    pub timezone: String,
    pub label: String,
    pub enabled: bool,
    pub pending_fire_count: u32,
    pub updated_at: i64,
    pub wake_up: bool,
    pub overdue_since: Option<i64>,
    pub next_run_at: Option<i64>,
}

impl BotRoutine {
    pub fn sample(id: &str, bot_id: &str, name: &str, label: &str, updated_at: i64) -> Self {
        Self {
            id: id.to_owned(),
            bot_id: bot_id.to_owned(),
            name: name.to_owned(),
            prompt: "Plan this week's meals.".to_owned(),
            schedule: BotRoutineSchedule { kind: "weekly".to_owned(), days: vec![0], time: "08:41".to_owned() },
            timezone: "UTC".to_owned(),
            label: label.to_owned(),
            enabled: true,
            pending_fire_count: 0,
            updated_at,
            wake_up: false,
            overdue_since: None,
            next_run_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutineUpdateInput {
    pub bot_id: String,
    pub id: String,
    pub expected_updated_at: i64,
    pub enabled: bool,
}

pub trait BotRoutinesHost {
    fn routines_list(&mut self, bot_id: &str) -> Result<Vec<BotRoutine>, String>;
    fn routines_update(&mut self, input: RoutineUpdateInput) -> Result<BotRoutine, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoutineEditorState {
    Closed,
    New,
    Suggestion,
    Edit(String),
}

/// Production routines overview state (Suggested card, list, toggles, Add routine dialog).
pub struct RoutinesState {
    pub bot_id: String,
    pub storage: Rc<dyn PanelStorage>,
    pub routines: Vec<BotRoutine>,
    pub loading: bool,
    pub failed: bool,
    pub suggested_hidden: bool,
    pub editor: RoutineEditorState,
    pub focus_target: String,
    pub updates: Vec<RoutineUpdateInput>,
}

impl RoutinesState {
    pub fn new(bot_id: &str, storage: Rc<dyn PanelStorage>) -> Self {
        let key = format!("{BOT_PANEL_SUGGESTED_HIDDEN_PREFIX}{bot_id}");
        let suggested_hidden = read_stored(&storage, &key).as_deref() == Some("true");
        Self {
            bot_id: bot_id.to_owned(),
            storage,
            routines: Vec::new(),
            loading: false,
            failed: false,
            suggested_hidden,
            editor: RoutineEditorState::Closed,
            focus_target: "bot-panel-activity-tab".to_owned(),
            updates: Vec::new(),
        }
    }

    pub fn set_bot(&mut self, bot_id: &str) {
        self.bot_id = bot_id.to_owned();
        let key = format!("{BOT_PANEL_SUGGESTED_HIDDEN_PREFIX}{bot_id}");
        self.suggested_hidden = read_stored(&self.storage, &key).as_deref() == Some("true");
    }

    pub fn load(&mut self, host: &mut dyn BotRoutinesHost) -> bool {
        self.loading = true;
        match host.routines_list(&self.bot_id) {
            Ok(routines) => {
                self.routines = routines;
                self.loading = false;
                self.failed = false;
                true
            }
            Err(_) => {
                self.loading = false;
                self.failed = true;
                false
            }
        }
    }

    pub fn set_routines(&mut self, routines: Vec<BotRoutine>) {
        self.routines = routines;
        self.loading = false;
        self.failed = false;
    }

    /// Inline switch toggle: optimistic update, production update input, placeholder on error.
    pub fn toggle_enabled(&mut self, routine_id: &str, enabled: bool, host: &mut dyn BotRoutinesHost) -> bool {
        let Some(existing) = self.routines.iter().find(|r| r.id == routine_id).cloned() else {
            return false;
        };
        if let Some(routine) = self.routines.iter_mut().find(|r| r.id == routine_id) {
            routine.enabled = enabled;
        }
        let input = RoutineUpdateInput {
            bot_id: self.bot_id.clone(),
            id: routine_id.to_owned(),
            expected_updated_at: existing.updated_at,
            enabled,
        };
        self.updates.push(input.clone());
        match host.routines_update(input) {
            Ok(saved) => {
                if let Some(routine) = self.routines.iter_mut().find(|r| r.id == saved.id) {
                    *routine = saved;
                }
                true
            }
            Err(_) => {
                if let Some(routine) =
                    self.routines.iter_mut().find(|r| r.id == existing.id && r.updated_at == existing.updated_at)
                {
                    routine.enabled = existing.enabled;
                }
                false
            }
        }
    }

    pub fn editor_title(&self) -> Option<&'static str> {
        match self.editor {
            RoutineEditorState::Closed => None,
            _ => Some("Add routine"),
        }
    }

    /// Local inline toggle used by the view when no persistence host is attached.
    pub fn toggle_local(&mut self, routine_id: &str) {
        if let Some(routine) = self.routines.iter_mut().find(|r| r.id == routine_id) {
            routine.enabled = !routine.enabled;
        }
    }

    pub fn open_editor(&mut self, editor: RoutineEditorState) {
        self.editor = editor;
    }

    pub fn open_add_routine(&mut self) {
        self.open_editor(RoutineEditorState::New);
    }

    pub fn open_suggested(&mut self) {
        self.open_editor(RoutineEditorState::Suggestion);
    }

    pub fn cancel_editor(&mut self) {
        self.editor = RoutineEditorState::Closed;
    }

    /// The Suggested card's Hide button: persists per-Bot and keeps focus in the panel.
    pub fn hide_suggested(&mut self) {
        self.suggested_hidden = true;
        let key = format!("{BOT_PANEL_SUGGESTED_HIDDEN_PREFIX}{}", self.bot_id);
        let _ignored = self.storage.set_item(&key, "true");
        self.focus_target = "bot-panel-activity-tab".to_owned();
    }

    pub fn show_suggested(&self) -> bool {
        self.routines.is_empty() && !self.suggested_hidden && !self.loading && !self.failed
    }
}

// ---------------------------------------------------------------------------------------------
// Files state machine (stale-while-refresh, previews, reveal, search, filters)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum FilesReply<T> {
    Ready(Result<T, String>),
    Pending,
}

/// The IPC host for the Library tab (`bots:files:*`).
pub trait BotFilesHost {
    fn files_list(&mut self, bot_id: &str) -> FilesReply<WorkspaceFileIndex>;
    fn files_read(&mut self, bot_id: &str, path: &str) -> FilesReply<WorkspaceFileDocument>;
    fn files_read_image(&mut self, bot_id: &str, path: &str) -> FilesReply<WorkspaceImageDocument>;
    fn files_reveal(&mut self, bot_id: &str, path: &str) -> Result<String, String>;
}

/// A host whose reads are all empty (for view-only contexts).
pub struct EmptyFilesHost;

impl BotFilesHost for EmptyFilesHost {
    fn files_list(&mut self, _bot_id: &str) -> FilesReply<WorkspaceFileIndex> {
        FilesReply::Ready(Ok(WorkspaceFileIndex::default()))
    }

    fn files_read(&mut self, _bot_id: &str, path: &str) -> FilesReply<WorkspaceFileDocument> {
        FilesReply::Ready(Ok(WorkspaceFileDocument {
            path: path.to_owned(),
            content: String::new(),
            size: Some(0.0),
            modified_at: None,
            version: None,
        }))
    }

    fn files_read_image(&mut self, _bot_id: &str, path: &str) -> FilesReply<WorkspaceImageDocument> {
        FilesReply::Ready(Err(format!("{path} is not a supported image.")))
    }

    fn files_reveal(&mut self, _bot_id: &str, _path: &str) -> Result<String, String> {
        Ok(String::new())
    }
}

static HANDLED_FILE_REQUESTS: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();

fn handled_requests() -> &'static Mutex<HashSet<u64>> {
    HANDLED_FILE_REQUESTS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn reset_handled_file_requests_for_tests() {
    if let Ok(mut map) = handled_requests().lock() {
        map.clear();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Loading,
    Ready { value: T, refresh_error: Option<String> },
    Failed { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectUrl {
    pub url: String,
    pub mime_type: String,
    pub size: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectUrlRegistry {
    pub next: u32,
    pub created: Vec<ObjectUrl>,
    pub revoked: Vec<String>,
}

impl ObjectUrlRegistry {
    pub fn create(&mut self, mime_type: &str, size: usize) -> String {
        self.next += 1;
        let url = format!("blob:bot-image-{}", self.next);
        self.created.push(ObjectUrl { url: url.clone(), mime_type: mime_type.to_owned(), size });
        url
    }

    pub fn revoke(&mut self, url: &str) {
        if !self.revoked.iter().any(|existing| existing == url) {
            self.revoked.push(url.to_owned());
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImagePreview {
    pub path: String,
    pub url: String,
    pub mime_type: String,
    pub size: f64,
    pub modified_at: f64,
    pub bytes_len: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileViewerState {
    Loading,
    Text { document: WorkspaceFileDocument, refresh_error: Option<String> },
    Image { preview: ImagePreview, refresh_error: Option<String> },
    Unavailable { path: String, message: String },
    Failed { message: String },
}

impl FileViewerState {
    pub fn text_content(&self) -> Option<&str> {
        match self {
            Self::Text { document, .. } => Some(&document.content),
            _ => None,
        }
    }

    pub fn image_preview(&self) -> Option<&ImagePreview> {
        match self {
            Self::Image { preview, .. } => Some(preview),
            _ => None,
        }
    }

    pub fn unavailable_message(&self) -> Option<&str> {
        match self {
            Self::Unavailable { message, .. } => Some(message),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceFileOpenErrorPresentation {
    pub retryable: bool,
    pub guidance: Option<String>,
}

const PERMANENT_OPEN_ERRORS: &[(&str, &str)] = &[
    (
        "is binary and cannot be edited as text",
        "Aiden edits text files only. Open it in Browser or another app instead.",
    ),
    ("is too large to edit in Aiden", "Open this file in another editor, or ask the agent to work with it."),
    (
        "has too many lines to edit safely in Aiden",
        "Open this file in another editor, or ask the agent to work with it.",
    ),
    ("is not valid UTF-8 text", "Convert the file to UTF-8, or open it in another editor."),
    ("is not a file", "Choose a file from the list instead."),
];

pub fn workspace_file_open_error_presentation(message: &str) -> WorkspaceFileOpenErrorPresentation {
    let trimmed = message.trim().trim_end_matches('.');
    if let Some((_, guidance)) = PERMANENT_OPEN_ERRORS.iter().find(|(needle, _)| {
        if needle.contains("in Aiden") || needle.contains("Aiden") {
            trimmed.contains(needle)
        } else {
            trimmed.ends_with(needle)
        }
    }) {
        return WorkspaceFileOpenErrorPresentation { retryable: false, guidance: Some((*guidance).to_owned()) };
    }
    WorkspaceFileOpenErrorPresentation { retryable: true, guidance: None }
}

fn permanent_image_error(message: &str) -> bool {
    let trimmed = message.trim().trim_end_matches('.');
    [
        "is not a supported image",
        "is empty and cannot be previewed",
        "is too large to preview in Aiden",
        "is not a file",
    ]
    .iter()
    .any(|needle| trimmed.ends_with(needle) || trimmed.contains(needle))
}

fn unavailable_message_for_text_read_error(message: &str) -> Option<String> {
    let presentation = workspace_file_open_error_presentation(message);
    if presentation.retryable {
        return None;
    }
    let trimmed = message.trim().trim_end_matches('.');
    if trimmed.ends_with("is binary and cannot be edited as text") || trimmed.ends_with("is not valid UTF-8 text") {
        return Some("Preview isn’t available for binary files.".to_owned());
    }
    if trimmed.contains("is too large to edit in Aiden") || trimmed.contains("has too many lines") {
        return Some("This file is too large to preview here.".to_owned());
    }
    Some(message.trim().to_owned())
}

pub fn format_file_size(bytes: Option<f64>) -> Option<String> {
    let bytes = bytes.filter(|b| b.is_finite() && *b >= 0.0)?;
    if bytes < 1024.0 {
        Some(format!("{} B", bytes.round() as i64))
    } else if bytes < 1024.0 * 1024.0 {
        let kb = (bytes / 1024.0).round().max(1.0);
        Some(format!("{} KB", kb as i64))
    } else {
        Some(format!("{:.1} MB", bytes / (1024.0 * 1024.0)))
    }
}

/// The rows shown in a Library group before Show more (`INITIAL_ROWS_PER_GROUP` / search limit).
pub fn library_group_limit(has_query: bool) -> usize {
    if has_query { 25 } else { 5 }
}

pub fn library_visible_count(items: usize, expanded: bool, has_query: bool) -> usize {
    if expanded { items } else { items.min(library_group_limit(has_query)) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusSwap {
    Heading,
    Row(String),
}

/// The Library tab's production state machine (`BotPanelFiles`).
pub struct BotFilesState {
    pub bot_id: String,
    pub bot_name: String,
    pub host: Rc<RefCell<dyn BotFilesHost>>,
    pub urls: Rc<RefCell<ObjectUrlRegistry>>,
    pub active: bool,
    pub index: Load<WorkspaceFileIndex>,
    pub path: Option<String>,
    pub viewer: Option<FileViewerState>,
    pub reveal_error: Option<String>,
    pub filter: BotLibraryFilter,
    pub query: String,
    pub expanded_buckets: HashSet<BotLibraryBucketId>,
    pub search_open: bool,
    pub search_request: u64,
    pub search_query_edit: TextEdit,
    pub file_open: bool,
    pub focus_target: Option<String>,
    pub focus_after_swap: Option<FocusSwap>,
    pub list_attempt: u64,
    pub document_attempt: u64,
    pub last_revealed: Option<String>,
    prev_search_open: bool,
    prev_search_request: u64,
    pending_list_token: Option<u64>,
    pending_read_token: Option<u64>,
    pending_image_token: Option<u64>,
    next_token: u64,
    handled_request_key: Option<u64>,
}

impl BotFilesState {
    pub fn new(bot_id: &str, bot_name: &str, active: bool, host: Rc<RefCell<dyn BotFilesHost>>) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            bot_name: bot_name.to_owned(),
            host,
            urls: Rc::new(RefCell::new(ObjectUrlRegistry::default())),
            active,
            index: Load::Loading,
            path: None,
            viewer: None,
            reveal_error: None,
            filter: BotLibraryFilter::All,
            query: String::new(),
            expanded_buckets: HashSet::new(),
            search_open: false,
            search_request: 0,
            search_query_edit: TextEdit::default(),
            file_open: false,
            focus_target: None,
            focus_after_swap: None,
            list_attempt: 0,
            document_attempt: 0,
            last_revealed: None,
            prev_search_open: false,
            prev_search_request: 0,
            pending_list_token: None,
            pending_read_token: None,
            pending_image_token: None,
            next_token: 1,
            handled_request_key: None,
        }
    }

    pub fn with_urls(mut self, urls: Rc<RefCell<ObjectUrlRegistry>>) -> Self {
        self.urls = urls;
        self
    }

    fn alloc_token(&mut self) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        token
    }

    fn pending_request_for(&self, request: Option<&BotPanelFileRequest>) -> Option<BotPanelFileRequest> {
        let request = request?;
        if request.bot_id != self.bot_id {
            return None;
        }
        let handled = handled_requests().lock().ok().is_some_and(|map| map.contains(&request.key));
        if handled { None } else { Some(request.clone()) }
    }

    fn mark_request_handled(&mut self, key: u64) {
        if let Ok(mut map) = handled_requests().lock() {
            map.insert(key);
        }
        self.handled_request_key = Some(key);
    }

    /// Mount: apply the initial ready state (active tab read, pending file request).
    pub fn mount(&mut self, request: Option<&BotPanelFileRequest>) {
        if self.active {
            self.start_list();
        }
        self.apply_request(request);
    }

    /// Apply a file request once for its own Bot and only once across remounts.
    pub fn apply_request(&mut self, request: Option<&BotPanelFileRequest>) {
        let Some(pending) = self.pending_request_for(request) else { return };
        self.mark_request_handled(pending.key);
        self.focus_after_swap = Some(FocusSwap::Heading);
        self.path = Some(pending.path);
        self.reveal_error = None;
        self.file_open = true;
        if self.active {
            self.start_viewer();
        }
    }

    pub fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        if !active {
            return;
        }
        if !matches!(self.index, Load::Ready { .. }) {
            self.index = Load::Loading;
        }
        self.start_list();
        if self.path.is_some() {
            self.start_viewer();
        }
    }

    pub fn on_bot_changed(&mut self, bot_id: &str, has_session: bool) {
        if !self.active || bot_id != self.bot_id || !has_session {
            return;
        }
        self.list_attempt += 1;
        self.document_attempt += 1;
        self.start_list();
        if self.path.is_some() {
            self.start_viewer();
        }
    }

    pub fn set_filter(&mut self, filter: BotLibraryFilter) {
        self.filter = filter;
    }

    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
        self.search_query_edit = TextEdit::new(query);
    }

    pub fn toggle_bucket(&mut self, bucket: BotLibraryBucketId) {
        if !self.expanded_buckets.remove(&bucket) {
            self.expanded_buckets.insert(bucket);
        }
    }

    pub fn set_search_open(&mut self, open: bool) {
        if open == self.search_open {
            return;
        }
        self.search_open = open;
        if !open {
            self.query.clear();
            self.search_query_edit = TextEdit::new("");
        }
        self.sync_search_effect();
    }

    pub fn request_search(&mut self) {
        self.search_request += 1;
        self.search_open = true;
        self.sync_search_effect();
    }

    pub fn sync_search(&mut self, search_open: bool, search_request: u64) {
        let opening = search_open && !self.prev_search_open;
        let requested = search_request != self.prev_search_request;
        self.prev_search_open = search_open;
        self.prev_search_request = search_request;
        self.search_open = search_open;
        if (opening || (requested && search_open)) && self.path.is_some() {
            self.set_path_internal(None, false);
            self.focus_target = Some("library-searchbox".to_owned());
        } else if !search_open {
            self.query.clear();
            self.search_query_edit = TextEdit::new("");
        } else if requested && search_open {
            self.focus_target = Some("library-searchbox".to_owned());
        }
    }

    fn sync_search_effect(&mut self) {
        let search_open = self.search_open;
        self.sync_search(search_open, self.search_request);
    }

    /// The search box's Escape key: clear the query first, then close search.
    pub fn on_search_escape(&mut self) -> bool {
        if !self.search_open {
            return false;
        }
        if !self.query.is_empty() {
            self.query.clear();
            self.search_query_edit = TextEdit::new("");
        } else {
            self.search_open = false;
            self.focus_target = Some("library-search-button".to_owned());
        }
        true
    }

    pub fn open_file(&mut self, path: &str) {
        self.focus_after_swap = Some(FocusSwap::Heading);
        self.path = Some(path.to_owned());
        self.reveal_error = None;
        self.file_open = true;
        if self.active {
            self.start_viewer();
        }
    }

    pub fn show_all_files(&mut self) {
        if let Some(path) = self.path.clone() {
            self.focus_after_swap = Some(FocusSwap::Row(path));
        }
        self.set_path_internal(None, true);
    }

    fn set_path_internal(&mut self, path: Option<String>, swap_focus: bool) {
        if path.is_none() {
            self.revoke_image_url();
            self.viewer = None;
        }
        self.path = path;
        self.reveal_error = None;
        self.file_open = self.path.is_some();
        if !swap_focus {
            self.focus_after_swap = None;
        }
    }

    fn revoke_image_url(&mut self) {
        if let Some(FileViewerState::Image { preview, .. }) = &self.viewer {
            self.urls.borrow_mut().revoke(&preview.url);
        }
    }

    fn start_list(&mut self) {
        let bot_id = self.bot_id.clone();
        let reply = self.host.borrow_mut().files_list(&bot_id);
        self.list_attempt += 1;
        match reply {
            FilesReply::Ready(result) => self.apply_list_result(result),
            FilesReply::Pending => {
                self.pending_list_token = Some(self.alloc_token());
            }
        }
    }

    fn apply_list_result(&mut self, result: Result<WorkspaceFileIndex, String>) {
        match result {
            Ok(value) => {
                self.index = Load::Ready { value, refresh_error: None };
            }
            Err(error) => {
                let message = if error.trim().is_empty() {
                    format!("Aiden couldn’t load {}’s files.", self.bot_name)
                } else {
                    error
                };
                self.index = match std::mem::replace(&mut self.index, Load::Loading) {
                    Load::Ready { value, .. } => Load::Ready { value, refresh_error: Some(message) },
                    _ => Load::Failed { message },
                };
            }
        }
    }

    pub fn pending_list_token(&self) -> Option<u64> {
        self.pending_list_token
    }

    pub fn pending_read_token(&self) -> Option<u64> {
        self.pending_read_token
    }

    pub fn resolve_list(&mut self, token: u64, result: Result<WorkspaceFileIndex, String>) -> bool {
        if self.pending_list_token != Some(token) {
            return false;
        }
        self.pending_list_token = None;
        self.apply_list_result(result);
        true
    }

    pub fn resolve_read(&mut self, token: u64, result: Result<WorkspaceFileDocument, String>) -> bool {
        if self.pending_read_token != Some(token) {
            return false;
        }
        self.pending_read_token = None;
        let Some(path) = self.path.clone() else { return false };
        self.apply_text_result(&path, result);
        true
    }

    pub fn resolve_image(&mut self, token: u64, result: Result<WorkspaceImageDocument, String>) -> bool {
        if self.pending_image_token != Some(token) {
            return false;
        }
        self.pending_image_token = None;
        let Some(path) = self.path.clone() else { return false };
        self.apply_image_result(&path, result);
        true
    }

    pub fn retry_list(&mut self) {
        self.focus_target = Some("library-list".to_owned());
        self.start_list();
    }

    pub fn retry_document(&mut self) {
        self.focus_target = Some("library-file-heading".to_owned());
        if self.active && self.path.is_some() {
            self.start_viewer();
        }
    }

    pub fn reveal(&mut self, path: &str) {
        let bot_id = self.bot_id.clone();
        match self.host.borrow_mut().files_reveal(&bot_id, path) {
            Ok(resolved) => {
                self.last_revealed = Some(resolved);
                self.reveal_error = None;
            }
            Err(error) => {
                self.reveal_error =
                    Some(if error.is_empty() { "Aiden couldn’t reveal that file.".to_owned() } else { error });
            }
        }
    }

    fn start_viewer(&mut self) {
        let Some(path) = self.path.clone() else {
            self.viewer = None;
            return;
        };
        self.reveal_error = None;
        let file_name = path.rsplit('/').next().unwrap_or(&path);
        let mode = library_file_preview_mode(file_name);
        if mode == BotLibraryPreviewMode::Unavailable {
            let message = library_unavailable_preview_message(file_name);
            self.revoke_image_url();
            self.viewer = Some(FileViewerState::Unavailable { path, message });
            return;
        }
        let bot_id = self.bot_id.clone();
        match mode {
            BotLibraryPreviewMode::Image => {
                let showing = matches!(
                    &self.viewer,
                    Some(FileViewerState::Image { preview, .. }) if preview.path == path
                );
                if !showing {
                    self.viewer = Some(FileViewerState::Loading);
                }
                let reply = self.host.borrow_mut().files_read_image(&bot_id, &path);
                match reply {
                    FilesReply::Ready(result) => self.apply_image_result(&path, result),
                    FilesReply::Pending => {
                        self.pending_image_token = Some(self.alloc_token());
                    }
                }
            }
            _ => {
                let showing = matches!(
                    &self.viewer,
                    Some(FileViewerState::Text { document, .. }) if document.path == path
                );
                self.revoke_image_url();
                if !showing {
                    self.viewer = Some(FileViewerState::Loading);
                }
                let reply = self.host.borrow_mut().files_read(&bot_id, &path);
                match reply {
                    FilesReply::Ready(result) => self.apply_text_result(&path, result),
                    FilesReply::Pending => {
                        self.pending_read_token = Some(self.alloc_token());
                    }
                }
            }
        }
    }

    fn apply_text_result(&mut self, path: &str, result: Result<WorkspaceFileDocument, String>) {
        match result {
            Ok(document) => {
                self.revoke_image_url();
                self.viewer = Some(FileViewerState::Text { document, refresh_error: None });
            }
            Err(error) => {
                let message =
                    if error.trim().is_empty() { "Aiden couldn’t open that file.".to_owned() } else { error };
                if let Some(unavailable) = unavailable_message_for_text_read_error(&message) {
                    self.revoke_image_url();
                    self.viewer = Some(FileViewerState::Unavailable { path: path.to_owned(), message: unavailable });
                    return;
                }
                let showing = matches!(
                    &self.viewer,
                    Some(FileViewerState::Text { document, .. }) if document.path == path
                );
                if showing {
                    if let Some(FileViewerState::Text { refresh_error, .. }) = &mut self.viewer {
                        *refresh_error = Some(message);
                    }
                } else {
                    self.viewer = Some(FileViewerState::Failed { message });
                }
            }
        }
    }

    fn apply_image_result(&mut self, path: &str, result: Result<WorkspaceImageDocument, String>) {
        match result {
            Ok(document) => {
                self.revoke_image_url();
                let url = self.urls.borrow_mut().create(&document.mime_type, document.data.len());
                self.viewer = Some(FileViewerState::Image {
                    preview: ImagePreview {
                        path: document.path,
                        url,
                        mime_type: document.mime_type,
                        size: document.size,
                        modified_at: document.modified_at,
                        bytes_len: document.data.len(),
                    },
                    refresh_error: None,
                });
            }
            Err(error) => {
                let message =
                    if error.trim().is_empty() { "Aiden couldn’t preview that image.".to_owned() } else { error };
                if permanent_image_error(&message) {
                    self.revoke_image_url();
                    self.viewer = Some(FileViewerState::Unavailable { path: path.to_owned(), message });
                    return;
                }
                let showing = matches!(
                    &self.viewer,
                    Some(FileViewerState::Image { preview, .. }) if preview.path == path
                );
                if showing {
                    if let Some(FileViewerState::Image { refresh_error, .. }) = &mut self.viewer {
                        *refresh_error = Some(message);
                    }
                } else {
                    self.viewer = Some(FileViewerState::Failed { message });
                }
            }
        }
    }

    /// All entries currently known (empty unless the list is ready).
    pub fn all_entries(&self) -> &[WorkspaceFileEntry] {
        match &self.index {
            Load::Ready { value, .. } => &value.entries,
            _ => &[],
        }
    }

    pub fn sections(&self, now_ms: Option<f64>) -> Vec<BotLibrarySection> {
        build_library_sections(self.all_entries(), self.filter, &self.query, now_ms)
    }

    pub fn total_files(&self) -> usize {
        self.all_entries().iter().filter(|entry| entry.kind == WorkspaceFileKind::File).count()
    }

    pub fn focus_after_swap_taken(&mut self) -> Option<FocusSwap> {
        self.focus_after_swap.take()
    }

    pub fn is_refreshing_list(&self) -> bool {
        matches!(self.index, Load::Ready { refresh_error: Some(_), .. })
    }
}

// ---------------------------------------------------------------------------------------------
// Panel tab UI state and chat/sidebar integration
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct PanelTabUiState {
    pub visited: HashSet<BotPanelTab>,
    pub last_primary_tab: Option<BotPanelTab>,
    pub library_search_open: bool,
    pub library_file_open: bool,
    pub library_search_request: u64,
}

impl PanelTabUiState {
    pub fn mark_visited(&mut self, tab: BotPanelTab) -> bool {
        self.visited.insert(tab)
    }

    pub fn select_tab(&mut self, tab: BotPanelTab) {
        if !is_bot_panel_sub_view(tab) {
            self.last_primary_tab = Some(tab);
        }
        if tab != BotPanelTab::Files && self.library_search_open {
            self.library_search_open = false;
        }
        self.visited.insert(tab);
    }

    pub fn back_to_primary(&mut self) -> BotPanelTab {
        self.last_primary_tab.unwrap_or(BotPanelTab::Activity)
    }

    pub fn handle_toggle_library_search(&mut self) {
        if self.library_file_open {
            self.library_search_open = true;
            self.library_search_request += 1;
            return;
        }
        self.library_search_open = !self.library_search_open;
    }

    pub fn search_pressed(&self) -> bool {
        self.library_search_open && !self.library_file_open
    }

    pub fn on_file_open_change(&mut self, open: bool) {
        self.library_file_open = open;
    }
}

/// The chat pane's live reaction to the sidebar pin preference. Only the open Bot's own pin
/// change re-renders it; another Bot's pin or visit leaves `render_count` alone.
pub struct BotChatPaneState {
    pub bot_id: String,
    prefs: Rc<RefCell<crate::sidebar_preferences::BotSidebarPreferencesStore>>,
    listener_id: u64,
    dirty: Rc<Cell<bool>>,
    last_pinned: bool,
    pub render_count: usize,
}

impl BotChatPaneState {
    pub fn new(prefs: Rc<RefCell<crate::sidebar_preferences::BotSidebarPreferencesStore>>, bot_id: &str) -> Self {
        let last_pinned = prefs.borrow_mut().snapshot().pinned_bot_id.as_deref() == Some(bot_id);
        let dirty = Rc::new(Cell::new(false));
        let dirty_slot = Rc::clone(&dirty);
        let listener_id = prefs.borrow_mut().subscribe(move || dirty_slot.set(true));
        Self { bot_id: bot_id.to_owned(), prefs, listener_id, dirty, last_pinned, render_count: 1 }
    }

    /// The render scheduled by the preference store's notification (React `act` settle).
    pub fn flush(&mut self) -> bool {
        if !self.dirty.replace(false) {
            return false;
        }
        let pinned = self.prefs.borrow_mut().snapshot().pinned_bot_id.as_deref() == Some(self.bot_id.as_str());
        if pinned != self.last_pinned {
            self.last_pinned = pinned;
            self.render_count += 1;
            true
        } else {
            false
        }
    }
}

impl Drop for BotChatPaneState {
    fn drop(&mut self) {
        self.prefs.borrow_mut().unsubscribe(self.listener_id);
    }
}

/// A host for the chat header's Delete Bot confirmation.
pub trait BotDeleteHost {
    fn delete_bot(&mut self, bot_id: &str) -> Result<(), String>;
}

/// The Bot header's name button (opens Settings), ••• menu (Pin to top / Unpin, Delete Bot) and
/// the delete confirmation dialog. Delete calls the host only when confirmed.
pub struct BotChatHeaderState {
    pub bot_id: String,
    pub bot_name: String,
    pub panel: BotPanelStore,
    pub prefs: Rc<RefCell<crate::sidebar_preferences::BotSidebarPreferencesStore>>,
    pub more_menu_open: bool,
    pub delete_dialog_open: bool,
}

impl BotChatHeaderState {
    pub fn new(
        bot_id: &str,
        bot_name: &str,
        panel: BotPanelStore,
        prefs: Rc<RefCell<crate::sidebar_preferences::BotSidebarPreferencesStore>>,
    ) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            bot_name: bot_name.to_owned(),
            panel,
            prefs,
            more_menu_open: false,
            delete_dialog_open: false,
        }
    }

    /// The Bot's name button (`Planner settings`, `aria-controls="bot-panel"`): open Settings.
    pub fn click_name(&mut self) -> String {
        self.panel.actions().show(BotPanelTab::Advanced, BotPanelShowOptions::default());
        if self.panel.actions().consume_focus_request() {
            let target = "bot-panel-advanced-tab".to_owned();
            self.panel.set_focused(Some(&target));
            target
        } else {
            String::new()
        }
    }

    pub fn open_more_menu(&mut self) {
        self.more_menu_open = true;
    }

    pub fn menu_items(&self) -> Vec<&'static str> {
        let pinned = self.prefs.borrow_mut().snapshot().pinned_bot_id.as_deref() == Some(self.bot_id.as_str());
        vec![if pinned { "Unpin" } else { "Pin to top" }, "Delete Bot"]
    }

    pub fn choose_menu_item(&mut self, label: &str) {
        match label {
            "Pin to top" | "Unpin" => {
                self.prefs.borrow_mut().toggle_pin(&self.bot_id);
                self.more_menu_open = false;
            }
            "Delete Bot" => {
                self.more_menu_open = false;
                self.delete_dialog_open = true;
            }
            _ => {}
        }
    }

    pub fn delete_dialog_title(&self) -> String {
        format!("Delete {}?", self.bot_name)
    }

    pub fn cancel_delete(&mut self) {
        self.delete_dialog_open = false;
    }

    pub fn confirm_delete(&mut self, host: &mut dyn BotDeleteHost) -> bool {
        if !self.delete_dialog_open {
            return false;
        }
        match host.delete_bot(&self.bot_id) {
            Ok(()) => {
                self.delete_dialog_open = false;
                true
            }
            Err(_) => false,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Activity tab view model (memoized props + live events)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct ActivityProps {
    bot_name: String,
    entries: Vec<BotTranscriptEntry>,
    running: bool,
    loading: bool,
    failed: bool,
}

/// The Activity log component's props and render count. A streamed partial token changes the
/// live snapshot's partial text but leaves `entries` equal, so the memoized log does not redraw;
/// a new entry changes the props and redraws it.
pub struct ActivityTabModel {
    pub bot_name: String,
    pub live_here: bool,
    pub live: Option<LiveConsumer>,
    last_props: Option<ActivityProps>,
    pub render_count: usize,
}

impl ActivityTabModel {
    pub fn new(bot_name: &str) -> Self {
        Self { bot_name: bot_name.to_owned(), live_here: false, live: None, last_props: None, render_count: 0 }
    }

    pub fn mount_live(runtime: &BotLiveRuntime, bot_id: Option<&str>, bot_name: &str, live_here: bool) -> Self {
        let mut model =
            Self { bot_name: bot_name.to_owned(), live_here, live: None, last_props: None, render_count: 0 };
        if live_here && let Some(bot_id) = bot_id {
            model.live = Some(runtime.use_live(Some(bot_id)));
        }
        model.refresh();
        model
    }

    pub fn set_live_here(&mut self, runtime: &BotLiveRuntime, bot_id: &str, live_here: bool) {
        if self.live_here == live_here {
            return;
        }
        self.live_here = live_here;
        if live_here {
            self.live = Some(runtime.use_live(Some(bot_id)));
        } else {
            self.live = None;
        }
        self.refresh();
    }

    fn current_props(&self) -> ActivityProps {
        let snapshot = self.live.as_ref().and_then(|live| live.snapshot());
        ActivityProps {
            bot_name: self.bot_name.clone(),
            entries: snapshot.as_ref().map(|s| s.entries.clone()).unwrap_or_default(),
            running: snapshot.as_ref().is_some_and(|s| s.state.is_running()),
            loading: self.live_here && snapshot.is_none() && !self.live.as_ref().is_some_and(|l| l.failed()),
            failed: snapshot.is_none() && self.live.as_ref().is_some_and(|l| l.failed()),
        }
    }

    /// Called after the app processes live notifications; redraws only when memo props changed.
    pub fn refresh(&mut self) -> bool {
        let props = self.current_props();
        if self.last_props.as_ref() == Some(&props) {
            return false;
        }
        self.last_props = Some(props);
        self.render_count += 1;
        true
    }

    pub fn failed(&self) -> bool {
        self.current_props().failed
    }

    pub fn entries(&self) -> Vec<BotTranscriptEntry> {
        self.current_props().entries
    }

    pub fn replies(&self, now: i64) -> Vec<BotActivityReply> {
        let props = self.current_props();
        let _ignored = now;
        bot_activity_log(&props.entries, props.running)
    }

    pub fn retry(&mut self) {
        if let Some(live) = &self.live {
            live.reload();
        }
        self.refresh();
    }
}

/// The panel's Activity overview model for the Rune view (snapshot, routines, memory summary).
pub struct ActivityPanelState {
    pub entries: Vec<BotTranscriptEntry>,
    pub running: bool,
    pub loading: bool,
    pub failed: bool,
    pub failed_message: String,
}

impl ActivityPanelState {
    pub fn new(bot_name: &str) -> Self {
        Self {
            entries: Vec::new(),
            running: false,
            loading: false,
            failed: false,
            failed_message: format!("Aiden couldn’t load {bot_name}’s activity."),
        }
    }

    pub fn set_snapshot(&mut self, snapshot: &BotLiveSnapshot) {
        self.entries = snapshot.entries.clone();
        self.running = snapshot.state.is_running();
        self.loading = false;
        self.failed = false;
    }

    pub fn set_failed(&mut self, failed: bool) {
        self.failed = failed;
        if failed {
            self.loading = false;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Panel screen and Rune view
// ---------------------------------------------------------------------------------------------

/// The production panel screen state the Rune view draws and handlers mutate.
pub struct BotPanelScreen {
    pub panel: BotPanelStore,
    pub bot_id: String,
    pub bot_name: String,
    pub width: BotPanelWidthState,
    pub tabs: PanelTabUiState,
    pub activity: ActivityPanelState,
    pub routines: RoutinesState,
    pub memory: MemoryPanelState,
    pub files: BotFilesState,
    pub files_host: Rc<RefCell<dyn BotFilesHost>>,
    pub focus: Option<String>,
}

impl BotPanelScreen {
    pub fn new(panel: BotPanelStore, bot_id: &str, bot_name: &str, storage: Rc<dyn PanelStorage>) -> Self {
        let host: Rc<RefCell<dyn BotFilesHost>> = Rc::new(RefCell::new(EmptyFilesHost));
        let files = BotFilesState::new(bot_id, bot_name, false, Rc::clone(&host));
        let mut screen = Self {
            panel,
            bot_id: bot_id.to_owned(),
            bot_name: bot_name.to_owned(),
            width: BotPanelWidthState::new(storage, BOT_PANEL_WIDTH_BOUNDS),
            tabs: PanelTabUiState::default(),
            activity: ActivityPanelState::new(bot_name),
            routines: RoutinesState::new(bot_id, Rc::new(MemoryPanelStorage::new())),
            memory: MemoryPanelState::new(bot_id, bot_name),
            files,
            files_host: host,
            focus: None,
        };
        screen.tabs.mark_visited(BotPanelTab::Activity);
        screen
    }

    pub fn with_routines_storage(mut self, storage: Rc<dyn PanelStorage>) -> Self {
        self.routines.storage = storage;
        self
    }

    pub fn with_files_host(mut self, host: Rc<RefCell<dyn BotFilesHost>>) -> Self {
        let files = BotFilesState::new(&self.bot_id, &self.bot_name, false, Rc::clone(&host));
        self.files = files;
        self.files_host = host;
        self
    }

    pub fn focus_key(&self) -> Option<String> {
        self.panel.focused().or_else(|| self.focus.clone())
    }

    fn set_focus(&mut self, key: &str) {
        self.focus = Some(key.to_owned());
        self.panel.set_focused(Some(key));
    }

    fn selected_focus_key(&self) -> String {
        let tab = self.panel.tab();
        if is_bot_panel_sub_view(tab) {
            "bot-panel-back".to_owned()
        } else {
            match tab {
                BotPanelTab::Files => "bot-panel-files-tab".to_owned(),
                BotPanelTab::Advanced => "bot-panel-advanced-tab".to_owned(),
                _ => "bot-panel-activity-tab".to_owned(),
            }
        }
    }

    /// The person flipped the panel toggle: open focuses the selected tab; close returns focus.
    pub fn toggle_panel(&mut self) {
        if self.panel.is_open() {
            self.panel.actions().close();
            let target = self.panel.focused().unwrap_or_else(|| BOT_PANEL_TOGGLE_KEY.to_owned());
            self.set_focus(&target);
        } else {
            self.panel.actions().toggle();
            if self.panel.actions().consume_focus_request() {
                let target = self.selected_focus_key();
                self.set_focus(&target);
            }
        }
    }

    pub fn consume_focus_request(&mut self) -> Option<String> {
        if self.panel.actions().consume_focus_request() {
            let target = self.selected_focus_key();
            self.set_focus(&target);
            Some(target)
        } else {
            None
        }
    }

    pub fn select_tab(&mut self, tab: BotPanelTab) {
        self.panel.actions().set_tab(tab);
        self.tabs.select_tab(tab);
        self.files.set_active(tab == BotPanelTab::Files);
        let key = if is_bot_panel_sub_view(tab) {
            "bot-panel-back".to_owned()
        } else {
            format!("bot-panel-{}-tab", tab.as_str())
        };
        self.set_focus(&key);
    }

    pub fn back_from_sub_view(&mut self) {
        let tab = self.tabs.back_to_primary();
        self.select_tab(tab);
    }

    pub fn close_panel(&mut self) {
        self.panel.actions().close();
        let target = self.panel.focused().unwrap_or_else(|| BOT_PANEL_TOGGLE_KEY.to_owned());
        self.set_focus(&target);
    }

    pub fn open_memory_from_activity(&mut self) {
        self.select_tab(BotPanelTab::Memory);
    }

    pub fn handle_toggle_library_search(&mut self) {
        self.tabs.handle_toggle_library_search();
        self.files.sync_search(self.tabs.library_search_open, self.tabs.library_search_request);
        self.tabs.on_file_open_change(self.files.file_open);
    }

    pub fn open_file_chip(&mut self, path: &str) {
        self.panel.actions().show(BotPanelTab::Files, BotPanelShowOptions::path(self.bot_id.clone(), path.to_owned()));
        self.tabs.select_tab(BotPanelTab::Files);
        self.files.set_active(true);
        let request = self.panel.file_request();
        self.files.apply_request(request.as_ref());
        self.tabs.on_file_open_change(self.files.file_open);
    }

    pub fn on_panel_file_request_applied(&mut self, was_file_open: bool) {
        let _ignored = was_file_open;
        self.tabs.on_file_open_change(self.files.file_open);
    }
}

fn header_mode(tab: BotPanelTab) -> &'static str {
    if is_bot_panel_sub_view(tab) { "subview" } else { "hero" }
}

/// Data marker on the panel root for hit-test inspection (`data-state` / tab).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotPanelStateMarker {
    pub open: bool,
    pub tab: &'static str,
}

/// Data marker on the persistent header (`data-bot-panel-header`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotPanelHeaderMarker(pub &'static str);

/// The Bot panel's Rune view. It draws the persistent header, the fixed primary tabs and the
/// selected tab body; handlers mutate the production state machine.
pub fn bot_panel_view(s: &BotPanelScreen, _cx: &mut Cx<BotPanelScreen>) -> El {
    let look = crate::Look::fallback(false);
    bot_panel_ui(s, &look.p, &look.t)
}

pub fn bot_panel_ui(s: &BotPanelScreen, p: &Pal, t: &Type) -> El {
    let panel_state = s.panel.state();
    let open = panel_state.open;
    let tab = panel_state.tab;
    let mut root = col().key("bot-panel-root").w_full().h_full().gap(8.0).fill(p.window_base);
    // The chat header's panel toggle.
    let toggle_label = if open { "Hide panel" } else { "Show panel" };
    let toggle = Button::<BotPanelScreen>::new(BOT_PANEL_TOGGLE_KEY, toggle_label)
        .variant(Variant::Muted)
        .size(Size::Small)
        .pressed(open)
        .on_press(|s, tx| {
            s.toggle_panel();
            if let Some(target) = s.focus_key() {
                tx.focus(target, true);
            }
        })
        .build(p, t)
        .on_focus_change(|s: &mut BotPanelScreen, on, _tx| {
            if on {
                s.set_focus(BOT_PANEL_TOGGLE_KEY);
            }
        });
    root = root.child(row().key("bot-panel-chat-chrome").gap(8.0).items_center().child(toggle));

    let mut panel = col()
        .key("bot-panel")
        .role("complementary")
        .label("Bot panel")
        .data(BotPanelStateMarker { open, tab: tab.as_str() })
        .w(420.0)
        .h_full()
        .padding(12.0)
        .fill(p.popover)
        .on_key_preview(|s: &mut BotPanelScreen, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape && s.panel.is_open() && s.panel.focus_inside_panel() {
                s.close_panel();
                tx.focus(BOT_PANEL_TOGGLE_KEY, false);
                return true;
            }
            false
        });

    if open {
        panel = panel.child(bot_panel_header_ui(s, p, t));
        panel = panel.child(bot_panel_body_ui(s, p, t));
    }
    root = root.on_key_preview(|s: &mut BotPanelScreen, ev: &rune::KeyEvent, tx: &mut Tx| {
        if ev.key == Key::Escape && s.panel.is_open() && s.panel.focus_inside_panel() {
            s.close_panel();
            tx.focus(BOT_PANEL_TOGGLE_KEY, false);
            return true;
        }
        false
    });
    root.child(panel)
}

fn bot_panel_header_ui(s: &BotPanelScreen, p: &Pal, t: &Type) -> El {
    let tab = s.panel.tab();
    let sub_view = is_bot_panel_sub_view(tab);
    let mode = header_mode(tab);
    let mut header = col()
        .key("bot-panel-header")
        .data(BotPanelHeaderMarker(mode))
        .w_full()
        .h(if sub_view { 44.0 } else { 150.0 })
        .padding(8.0)
        .gap(6.0)
        .fill(p.control);
    if sub_view {
        let top = row().w_full().gap(8.0).items_center();
        let back_label = format!("Back to {}", if s.bot_name.is_empty() { "Activity" } else { &s.bot_name });
        let back = Button::<BotPanelScreen>::new("bot-panel-back", &back_label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(&lucide::CHEVRON_LEFT)
            .aria_label(&back_label)
            .on_press(|s, tx| {
                s.back_from_sub_view();
                tx.focus(s.selected_focus_key(), true);
            })
            .build(p, t)
            .on_focus_change(|s: &mut BotPanelScreen, on, _| {
                if on {
                    s.set_focus("bot-panel-back")
                }
            });
        let title = bot_panel_sub_view_title(tab).unwrap_or("");
        let h2 = text(title)
            .key("bot-panel-subview-heading")
            .role("heading")
            .level(2)
            .label(title)
            .font(t.strong)
            .color(p.text);
        header = header.child(top.child(back).child(h2).child(bot_panel_close_button(s, p, t)));
    } else {
        let mut top = row().w_full().gap(8.0).items_center();
        if tab == BotPanelTab::Files {
            let pressed = s.tabs.search_pressed();
            let search = Button::<BotPanelScreen>::new("library-search-button", "Search library")
                .variant(Variant::Bar)
                .size(Size::Small)
                .icon_only()
                .icon(&lucide::SEARCH)
                .pressed(pressed)
                .on_press(|s, tx| {
                    s.handle_toggle_library_search();
                    if s.files.search_open && s.files.path.is_none() {
                        tx.focus("library-searchbox", true);
                    }
                })
                .build(p, t);
            top = top.child(search);
        }
        top = top.child(bot_panel_close_button(s, p, t));
        header = header.child(top);
        let look_label = format!("Change {}’s look", s.bot_name);
        let look_button = Button::<BotPanelScreen>::new("bot-panel-look", &look_label)
            .variant(Variant::Muted)
            .size(Size::Small)
            .aria_label(&look_label)
            .build(p, t);
        let name_label = format!("Rename {}", s.bot_name);
        let name_button = Button::<BotPanelScreen>::new("bot-panel-name", &s.bot_name)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .aria_label(&name_label)
            .build(p, t);
        header = header.child(row().gap(8.0).items_center().child(look_button).child(name_button));

        let mut tablist =
            row().key("bot-panel-tablist").role("tablist").label("Bot panel views").gap(4.0).focus_group();
        for (index, (entry_tab, label)) in BOT_PANEL_PRIMARY_TABS.iter().enumerate() {
            let selected = tab == *entry_tab;
            let key = format!("bot-panel-{}-tab", entry_tab.as_str());
            let mut trigger = el()
                .key(key.clone())
                .role("tab")
                .label(*label)
                .focusable(true)
                .tab_index(if selected { 0 } else { -1 })
                .focus_selected(selected)
                .h(28.0)
                .px(10.0)
                .items_center()
                .focus_default(p)
                .fill(if selected { p.fill_accent.rest } else { p.control })
                .child(text(*label).font(t.button).color(if selected { p.fill_accent.foreground } else { p.text }))
                .on_press_tx(move |s: &mut BotPanelScreen, tx: &mut Tx| {
                    s.select_tab(*entry_tab);
                    tx.focus(format!("bot-panel-{}-tab", entry_tab.as_str()), true);
                })
                .on_key(move |s: &mut BotPanelScreen, ev: &rune::KeyEvent, tx: &mut Tx| {
                    let next_index = match ev.key {
                        Key::Left => (index + BOT_PANEL_PRIMARY_TABS.len() - 1) % BOT_PANEL_PRIMARY_TABS.len(),
                        Key::Right => (index + 1) % BOT_PANEL_PRIMARY_TABS.len(),
                        Key::Home => 0,
                        Key::End => BOT_PANEL_PRIMARY_TABS.len() - 1,
                        _ => return false,
                    };
                    let (next_tab, _) = BOT_PANEL_PRIMARY_TABS[next_index];
                    s.select_tab(next_tab);
                    tx.focus(format!("bot-panel-{}-tab", next_tab.as_str()), true);
                    true
                });
            let focus_key = key.clone();
            trigger = trigger.on_focus_change(move |s: &mut BotPanelScreen, on, _| {
                if on {
                    s.set_focus(&focus_key);
                }
            });
            tablist = tablist.child(trigger);
        }
        header = header.child(tablist);
    }
    header
}

fn bot_panel_close_button(_s: &BotPanelScreen, p: &Pal, t: &Type) -> El {
    Button::<BotPanelScreen>::new("bot-panel-close", "Close Bot panel")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon_only()
        .icon(&lucide::X)
        .aria_label("Close Bot panel")
        .on_press(|s, tx| {
            s.close_panel();
            tx.focus(BOT_PANEL_TOGGLE_KEY, false);
        })
        .build(p, t)
}

fn bot_panel_body_ui(s: &BotPanelScreen, p: &Pal, t: &Type) -> El {
    let tab = s.panel.tab();
    if is_bot_panel_sub_view(tab) {
        let title = bot_panel_sub_view_title(tab).unwrap_or("");
        let mut region = col()
            .key(format!("bot-panel-{}-panel", tab.as_str()))
            .role("region")
            .label(title)
            .w_full()
            .h_full()
            .gap(8.0);
        if tab == BotPanelTab::Memory {
            region = region.child(memory_content_ui(s, p, t));
        } else if tab == BotPanelTab::Routines {
            let header = text("Routines").font(t.heading1).color(p.text);
            region = region.child(header).child(routines_ui(s, p, t));
        }
        return region;
    }
    let tab_label = match tab {
        BotPanelTab::Activity => "Activity",
        BotPanelTab::Files => "Library",
        BotPanelTab::Advanced => "Settings",
        _ => "Activity",
    };
    let mut panel =
        col().key(format!("bot-panel-{}-panel", tab.as_str())).role("tabpanel").label(tab_label).w_full().h_full();
    match tab {
        BotPanelTab::Activity => {
            let mut scroller = col()
                .key("bot-panel-activity-scroller")
                .tab_index(0)
                .focusable(true)
                .w_full()
                .h_full()
                .gap(8.0)
                .child(routines_ui(s, p, t))
                .child(
                    Button::<BotPanelScreen>::new("bot-panel-open-memory", "Memory")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(|s, tx| {
                            s.open_memory_from_activity();
                            tx.focus("bot-panel-back", true);
                        })
                        .build(p, t),
                )
                .child(text("Recent activity").font(t.strong).color(p.text2))
                .child(activity_log_ui(s, p, t));
            let _ignored = &mut scroller;
            panel = panel.child(scroller);
        }
        BotPanelTab::Files => {
            panel = panel.child(library_ui(s, p, t));
        }
        BotPanelTab::Advanced => {
            panel = panel.child(text("Settings").font(t.strong).color(p.text));
        }
        _ => {}
    }
    panel
}

fn routines_ui(s: &BotPanelScreen, p: &Pal, t: &Type) -> El {
    let routines = &s.routines;
    let mut card = col().key("bot-panel-routines").w_full().gap(6.0);
    if routines.loading {
        card = card.child(el().key("routines-loading").role("status").label("Loading routines"));
    } else if routines.failed {
        card = card.child(
            el().key("routines-error")
                .role("alert")
                .child(text("Couldn’t load routines.").font(t.small).color(p.text2)),
        );
    } else if routines.routines.is_empty() {
        if routines.show_suggested() {
            card = card.child(text("Suggested").font(t.small).color(p.text2));
            card = card.child(
                Button::<BotPanelScreen>::new("bot-panel-hide-suggested", "Hide")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|s, tx| {
                        s.routines.hide_suggested();
                        tx.focus("bot-panel-activity-tab", true);
                    })
                    .build(p, t),
            );
            card = card.child(
                Button::<BotPanelScreen>::new("bot-panel-create-routine", "Create a routine")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|s, _tx| s.routines.open_suggested())
                    .build(p, t),
            );
        }
    } else {
        let add = Button::<BotPanelScreen>::new("bot-panel-add-routine", "Add routine")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon_only()
            .icon(&lucide::PLUS)
            .aria_label("Add routine")
            .on_press(|s, _tx| s.routines.open_add_routine())
            .build(p, t);
        let mut list = el().key("routines-list").role("list").label("Routines").gap(4.0);
        for routine in &routines.routines {
            let id = routine.id.clone();
            let switch_el = switch(
                &format!("routine-toggle-{}", routine.id),
                &format!("Enable {}", routine.name),
                routine.enabled,
                move |_s: &mut BotPanelScreen| {},
                p,
            );
            let _ignored = id;
            let row_el = row()
                .gap(6.0)
                .items_center()
                .child(text(routine.label.clone()).font(t.small).color(p.text2))
                .child(switch_el);
            list = list.child(el().role("listitem").child(row_el));
        }
        card = card.child(add).child(list);
    }
    if !matches!(routines.editor, RoutineEditorState::Closed) {
        let dialog = col()
            .key("routine-editor-dialog")
            .role("dialog")
            .label("Add routine")
            .padding(12.0)
            .gap(6.0)
            .fill(p.popover)
            .child(text("Add routine").font(t.strong).color(p.text))
            .child(
                Button::<BotPanelScreen>::new("routine-editor-cancel", "Cancel")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(|s, _tx| s.routines.cancel_editor())
                    .build(p, t),
            );
        card = card.child(dialog);
    }
    card
}

fn activity_log_ui(s: &BotPanelScreen, p: &Pal, t: &Type) -> El {
    let activity = &s.activity;
    if activity.failed {
        return row()
            .key("activity-alert")
            .role("alert")
            .gap(6.0)
            .items_center()
            .child(text(activity.failed_message.clone()).font(t.small).color(p.status(aiden_ui::pal::Tone::Red).ink))
            .child(
                Button::<BotPanelScreen>::new("activity-retry", "Try again")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .icon(&lucide::ROTATE_CCW)
                    .on_press(|s, _tx| {
                        s.activity.set_failed(false);
                        s.activity.set_snapshot(&BotLiveSnapshot::idle(&s.bot_id));
                    })
                    .build(p, t),
            );
    }
    if activity.loading {
        return el().key("activity-loading").role("status").label("Loading activity");
    }
    let replies = bot_activity_log(&activity.entries, activity.running);
    if replies.is_empty() {
        return col().key("activity-empty").child(styled("No activity yet", Step::Strong, Ink::Primary, p, t)).child(
            styled(
                format!("When {} reads, searches or edits something, every step shows up here.", s.bot_name),
                Step::Small,
                Ink::Secondary,
                p,
                t,
            ),
        );
    }
    let now = 0;
    let mut list = col().key("activity-replies").gap(6.0);
    for reply in &replies {
        let title = if reply.routine { format!("{} (routine)", reply.title) } else { reply.title.clone() };
        let heading_text = format!("{} · {title}", format_bot_activity_when(reply.at, now));
        let mut steps =
            col().key(format!("activity-steps-{}", reply.id)).role("list").label(format!("Steps for {title}"));
        for step in &reply.steps {
            steps = steps.child(
                el().key(format!("activity-step-{}", step.id))
                    .role("listitem")
                    .child(text(bot_step_row_text(step)).font(t.small).color(p.text2)),
            );
        }
        list = list.child(
            col()
                .key(format!("activity-reply-{}", reply.id))
                .child(heading(heading_text, 3, Step::Small, p, t))
                .child(steps),
        );
    }
    list
}

fn library_ui(s: &BotPanelScreen, p: &Pal, t: &Type) -> El {
    let files = &s.files;
    let mut body = col().key("library-body").w_full().h_full().gap(6.0);
    if let Some(path) = &files.path {
        let file_name = path.rsplit('/').next().unwrap_or(path).to_owned();
        let mut top = row().gap(6.0).items_center();
        top = top.child(
            Button::<BotPanelScreen>::new("library-all-files", "All files")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::CHEVRON_LEFT)
                .on_press(|s, _tx| {
                    s.files.show_all_files();
                    s.tabs.on_file_open_change(false);
                })
                .build(p, t),
        );
        let show_header_reveal = matches!(&files.viewer, Some(v) if !matches!(v, FileViewerState::Unavailable { .. }))
            && files.viewer.is_some();
        if show_header_reveal {
            let path_for_reveal = path.clone();
            top = top.child(
                Button::<BotPanelScreen>::new("library-reveal", "Show in Finder")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::FOLDER_OPEN)
                    .on_press(move |s, _tx| s.files.reveal(&path_for_reveal))
                    .build(p, t),
            );
        }
        body = body.child(top);
        body = body.child(heading(file_name.clone(), 2, Step::Strong, p, t).key("library-file-heading"));
        if let Some(error) = &files.reveal_error {
            body = body.child(
                el().role("alert")
                    .child(text(error.clone()).font(t.small).color(p.status(aiden_ui::pal::Tone::Red).ink)),
            );
        }
        match &files.viewer {
            None | Some(FileViewerState::Loading) => {
                body = body.child(el().key("library-opening").role("status").label("Opening file"));
            }
            Some(FileViewerState::Failed { message }) => {
                body = body.child(file_retry_alert(message, p, t));
            }
            Some(FileViewerState::Unavailable { message, path: file_path, .. }) => {
                let path_for_reveal = file_path.clone();
                body = body.child(text(message.clone()).font(t.regular).color(p.text)).child(
                    Button::<BotPanelScreen>::new("library-reveal", "Show in Finder")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .icon(&lucide::FOLDER_OPEN)
                        .on_press(move |s, _tx| s.files.reveal(&path_for_reveal))
                        .build(p, t),
                );
            }
            Some(FileViewerState::Image { preview, refresh_error }) => {
                if let Some(error) = refresh_error {
                    body = body.child(file_retry_alert(error, p, t));
                }
                let alt = format!("Preview of {}", preview.path);
                body = body.child(
                    el().key("library-image-preview")
                        .role("image")
                        .label(&alt)
                        .data(ImagePreviewMarker {
                            url: preview.url.clone(),
                            mime_type: preview.mime_type.clone(),
                            size: preview.bytes_len,
                        })
                        .size(120.0, 80.0),
                );
            }
            Some(FileViewerState::Text { document, refresh_error }) => {
                if let Some(error) = refresh_error {
                    body = body.child(file_retry_alert(error, p, t));
                }
                let label = format!("Contents of {}", document.path);
                body = body.child(
                    text(document.content.clone())
                        .key("library-file-contents")
                        .label(label)
                        .data(LibraryFileContentsMarker {
                            path: document.path.clone(),
                            content: document.content.clone(),
                        })
                        .font(t.small)
                        .color(p.text),
                );
            }
        }
        return body;
    }
    if files.search_open {
        let edit = TextEdit::new(&files.query);
        let searchbox = text_input(&edit, t.regular)
            .key("library-searchbox")
            .role("searchbox")
            .label("Search library")
            .placeholder("Search library…", p.text2)
            .single_line()
            .w_full()
            .on_edit(|s: &mut BotPanelScreen| &mut s.files.search_query_edit)
            .on_input_change(|s: &mut BotPanelScreen, _tx| {
                s.files.query = s.files.search_query_edit.text.clone();
            })
            .on_key(|s: &mut BotPanelScreen, ev: &rune::KeyEvent, _tx| {
                if ev.key == Key::Escape {
                    s.files.on_search_escape();
                    return true;
                }
                false
            });
        body = body.child(searchbox);
    }
    let mut filters = row().key("library-filters").role("group").label("Filter library").gap(4.0);
    for (filter, label) in
        [(BotLibraryFilter::All, "All"), (BotLibraryFilter::Media, "Media"), (BotLibraryFilter::Files, "Files")]
    {
        filters = filters.child(
            Button::<BotPanelScreen>::new(format!("library-filter-{}", label.to_lowercase()), label)
                .variant(if files.filter == filter { Variant::Filled } else { Variant::Transparent })
                .size(Size::Small)
                .pressed(files.filter == filter)
                .on_press(move |s, _tx| s.files.set_filter(filter))
                .build(p, t),
        );
    }
    body = body.child(filters);
    match &files.index {
        Load::Ready { refresh_error: Some(error), .. } => {
            body = body.child(file_retry_alert(error, p, t));
        }
        _ => {}
    }
    match &files.index {
        Load::Loading => {
            body = body.child(el().key("library-loading").role("status").label("Loading files"));
        }
        Load::Failed { message } => {
            body = body.child(file_retry_alert(message, p, t));
        }
        Load::Ready { .. } => {
            let sections = files.sections(None);
            if files.total_files() == 0 {
                body = body.child(el().role("status").label("No files yet"));
            } else if sections.is_empty() {
                let title = if !files.query.trim().is_empty() {
                    "No matching files"
                } else if files.filter == BotLibraryFilter::Media {
                    "No media yet"
                } else {
                    "No files yet"
                };
                body = body.child(el().role("status").label(title));
            } else {
                let list_label = if sections.len() == 1 { "Files".to_owned() } else { String::new() };
                for section in &sections {
                    let label = if list_label == "Files" { "Files" } else { "files" };
                    let _ignored = label;
                    let this_label =
                        if sections.len() == 1 { "Files".to_owned() } else { format!("{} files", section.label) };
                    let limit = if files.query.trim().is_empty() { 5 } else { 25 };
                    let expanded = files.expanded_buckets.contains(&section.id);
                    let visible = if expanded { section.items.len() } else { section.items.len().min(limit) };
                    let mut list = el()
                        .key(format!("library-list-{}", section.label.to_lowercase()))
                        .role("list")
                        .label(this_label);
                    for item in section.items.iter().take(visible) {
                        let path = item.entry.path.clone();
                        let label = if item.show_parent_path {
                            format!("{}, {}", item.display_name, item.entry.parent_path)
                        } else {
                            item.display_name.clone()
                        };
                        list = list.child(
                            Button::<BotPanelScreen>::new(format!("library-file-{}", item.entry.path), label)
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .on_press(move |s, _tx| {
                                    s.files.open_file(&path);
                                    s.tabs.on_file_open_change(true);
                                })
                                .build(p, t),
                        );
                    }
                    body = body.child(heading(section.label.to_owned(), 2, Step::Small, p, t));
                    body = body.child(list);
                    if section.items.len() > limit {
                        let bucket = section.id;
                        let label = if expanded { "Show less" } else { "Show more" };
                        body = body.child(
                            Button::<BotPanelScreen>::new(
                                format!("library-more-{}", section.label.to_lowercase()),
                                label,
                            )
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(move |s, _tx| s.files.toggle_bucket(bucket))
                            .build(p, t),
                        );
                    }
                }
            }
        }
    }
    body
}

fn file_retry_alert(message: &str, p: &Pal, t: &Type) -> El {
    let message = message.to_owned();
    row()
        .role("alert")
        .gap(6.0)
        .items_center()
        .child(text(message).font(t.small).color(p.status(aiden_ui::pal::Tone::Red).ink))
        .child(
            Button::<BotPanelScreen>::new("library-retry", "Try again")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&lucide::ROTATE_CCW)
                .on_press(move |s, _tx| {
                    if s.files.path.is_some() {
                        s.files.retry_document();
                    } else {
                        s.files.retry_list();
                    }
                })
                .build(p, t),
        )
}

fn memory_content_ui(s: &BotPanelScreen, p: &Pal, t: &Type) -> El {
    let mut body = col().key("memory-content").gap(6.0);
    match &s.memory.view {
        Some(view) => {
            for entry in view.user.entries.iter().chain(view.memory.entries.iter()) {
                let entry_id = entry.id.clone();
                body = body.child(
                    row().gap(6.0).items_center().child(text(entry.text.clone()).font(t.regular).color(p.text)).child(
                        Button::<BotPanelScreen>::new("memory-options", "Memory options")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .icon_only()
                            .aria_label("Memory options")
                            .on_press(move |s, _tx| s.memory.open_options(&entry_id))
                            .build(p, t),
                    ),
                );
            }
        }
        None => {
            body = body.child(text("Nothing yet").font(t.small).color(p.text2));
        }
    }
    if let Some(editing) = &s.memory.editing {
        let mut dialog = col().key("memory-edit-dialog").role("dialog").label("Edit memory").gap(6.0);
        dialog = dialog.child(text("Edit memory").font(t.strong).color(p.text));
        let field = text_input(&editing.draft, t.regular)
            .key("memory-edit-input")
            .role("textbox")
            .label("Memory")
            .single_line()
            .w_full()
            .on_edit(|s: &mut BotPanelScreen| match s.memory.editing.as_mut() {
                Some(dialog) => &mut dialog.draft,
                None => panic!("memory edit dialog is open while its field is drawn"),
            });
        dialog = dialog.child(field).child(
            Button::<BotPanelScreen>::new("memory-save", "Save")
                .variant(Variant::Accent)
                .size(Size::Small)
                .on_press(|s: &mut BotPanelScreen, _tx| {
                    s.memory.apply_draft_to_view();
                })
                .build(p, t),
        );
        body = body.child(dialog);
    }
    body
}

/// Data marker for the image preview element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImagePreviewMarker {
    pub url: String,
    pub mime_type: String,
    pub size: usize,
}

/// Data marker for an open text file's contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryFileContentsMarker {
    pub path: String,
    pub content: String,
}

/// A compact BotPanelHeader-only view helper for tests or hosts embedding the header.
pub fn bot_panel_header_only(s: &BotPanelScreen, p: &Pal, t: &Type) -> El {
    bot_panel_header_ui(s, p, t)
}

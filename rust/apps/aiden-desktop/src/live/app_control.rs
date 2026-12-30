//! The window port Aiden Live uses to look at and move through Aiden.
//!
//! Live's provider runs on its own thread and the window belongs to the UI thread, so a look or an
//! action is a command the window answers. A command asks for a fresh frame, and [`observe`] reads
//! that frame's real accessibility tree: every control drawn, its state, and the Live guard attached
//! to it or anything around it. An action finds its control again in a fresh frame before each step,
//! so a control that went away, changed or became the user's own since the look is never used.
//!
//! React marks every region Live must leave alone. Not every Rune surface carries those marks yet,
//! so this fails closed: a control outside the regions listed in [`Area`] is the user's.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_feature_composer::ComposerHost;
use aiden_feature_live::live_guard::LiveGuard;
use aiden_live::gemini_live::app_control::provider::{
    AidenAppControlPort, AidenPageActionRequest, AidenPageActionResult,
};
use aiden_live::gemini_live::app_control::screen::{
    AIDEN_SCREEN_LIMITS, AidenContentRegionFacts, AidenScreen, AidenScreenElement, AidenScreenLimits,
    AidenWindowElement, CdpAxNode, ax_name, build_aiden_screen_from_elements,
};
use aiden_live::live_session_bus::BoxFuture;
use aiden_live::signal::AbortSignal;
use aiden_settings_core::{SettingsSection, SettingsSection as S};
use aiden_shell_core::app_navigation::NavigationStatus;
use rune::rune_json::Value;
use rune::{Key, KeyEvent, Mods, Pick, Picked, Runtime, Tx};

/// Live is there to open: this computer has it, and Settings leaves it on.
pub(crate) fn live_offered(app: &App) -> bool {
    app.live.enabled_ui && app.live.gemini_live
}

/// Checks every feature crate's Live guard marker on a Rune hit (`approvals`, `composer`,
/// `browser`, `bots`, and `live`). `"you"` anywhere in the hit path always wins over `"confirm"`.
pub fn picked_any_live_guard(picked: &Picked) -> Option<&'static str> {
    let live_guard = aiden_feature_live::live_guard::picked_guard(picked).map(|guard| match guard {
        LiveGuard::You | LiveGuard::UserOwned => "you",
        LiveGuard::Confirm => "confirm",
    });
    let guards = [
        aiden_feature_approvals::picked_live_guard(picked),
        aiden_feature_composer::picked_live_guard(picked),
        aiden_feature_browser::settings::picked_live_guard(picked),
        aiden_feature_bots::picked_live_guard(picked),
        live_guard,
    ];
    if guards.contains(&Some("you")) {
        return Some("you");
    }
    if guards.contains(&Some("confirm")) {
        return Some("confirm");
    }
    None
}

use super::locked;
use crate::app::{App, WakeSlot};

/// How long Live's thread waits for the window to answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

/// The Settings sections whose every control is the user's alone while Live moves through Aiden
/// (`LIVE_USER_ONLY_SECTIONS` in `settings-view.tsx`).
pub const LIVE_USER_ONLY_SECTIONS: &[SettingsSection] = &[
    S::Providers,
    S::AgentSlider,
    S::Websearch,
    S::ImageGeneration,
    S::About,
    S::Voice,
    S::Tts,
    S::GeminiLive,
    S::ComputerUse,
    S::Approvals,
    S::AppControls,
    S::RemoteAccess,
    S::PeerHosts,
    S::OtherApps,
    S::Bots,
    S::BotBubbles,
    S::BotComputers,
    S::Simulator,
    S::Mcp,
    S::ScheduledTasks,
    S::Limits,
    S::SubagentModels,
    S::Subagents,
    S::SubagentWatchdog,
    S::Hooks,
    S::Notifications,
    S::Experiments,
    S::Storage,
];

/// The guard every control in a section carries (`SettingsLiveGuard`).
pub fn user_only(section: SettingsSection) -> Option<&'static str> {
    LIVE_USER_ONLY_SECTIONS.contains(&section).then_some("you")
}

/// The sections where Live may flip switches, because they only change how Aiden looks
/// (`LIVE_SAFE_TOGGLE_SECTIONS`).
const LIVE_SAFE_TOGGLE_SECTIONS: &[SettingsSection] = &[S::Appearance, S::Links];

enum Command {
    Look {
        focus: Option<String>,
        mark_new: bool,
        limits: AidenScreenLimits,
        reply: SyncSender<Result<AidenScreen, String>>,
    },
    Act(Box<Act>),
    Open {
        place: String,
        stop: AbortSignal,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
    },
}

/// One action on its way to a control, re-checked on a fresh frame before each step.
struct Act {
    element: AidenScreenElement,
    request: AidenPageActionRequest,
    stop: AbortSignal,
    /// The session that asked. Closing it drops the action.
    closed: Arc<AtomicBool>,
    /// Runs from when Live's thread began to wait, for [`ANSWER_TIMEOUT`]. Nothing happens after it
    /// was told nothing did.
    asked: aiden_core::SystemClock,
    reply: SyncSender<Result<AidenPageActionResult, String>>,
    stage: Stage,
    /// Frames spent in this stage.
    frames: u32,
}

impl Act {
    fn over(&self) -> bool {
        self.stop.is_aborted()
            || self.closed.load(Ordering::SeqCst)
            || aiden_core::Clock::monotonic(&self.asked) >= ANSWER_TIMEOUT
    }

    fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.frames = 0;
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Check,
    /// Asked to scroll into view.
    Scrolling,
    /// Asked to take the keyboard, as a press does.
    Focusing,
    /// Used; the next frame says how it looks now.
    Used {
        opens: bool,
        scroll_from: Option<f64>,
    },
}

/// What `poll` does for an action the last frame allowed.
enum Step {
    ScrollTo,
    Focus,
    /// The control has the keyboard: send these, as typed.
    Keys {
        keys: Vec<KeyEvent>,
        opens: bool,
    },
    /// Puts text in the message box.
    Message(String),
    Scroll {
        view: String,
        direction: String,
        from: f64,
    },
}

type Listener = Arc<dyn Fn() + Send + Sync>;

/// What every session's port and the window share.
pub(super) struct Bridge {
    queue: Mutex<VecDeque<Command>>,
    /// Looks and actions the next drawn frame answers.
    waiting: Mutex<Vec<Command>>,
    /// Steps that frame allowed, for the next `poll`.
    ready: Mutex<Vec<(Box<Act>, Step)>>,
    /// Bumped to make a window that is standing still draw a frame.
    frame: AtomicU64,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_listener: AtomicU64,
    last_route: Mutex<Option<String>>,
    /// Each control's number, kept for as long as the app runs so an old number never names a
    /// different control.
    ids: Mutex<HashMap<String, u64>>,
    seen: Mutex<Option<HashSet<String>>>,
    wake: WakeSlot,
}

impl Bridge {
    pub(super) fn new(wake: WakeSlot) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            waiting: Mutex::new(Vec::new()),
            ready: Mutex::new(Vec::new()),
            frame: AtomicU64::new(0),
            listeners: Mutex::new(Vec::new()),
            next_listener: AtomicU64::new(0),
            last_route: Mutex::new(None),
            ids: Mutex::new(HashMap::new()),
            seen: Mutex::new(None),
            wake,
        })
    }

    fn push(&self, command: Command) {
        locked(&self.queue).push_back(command);
        self.wake.wake();
    }

    /// Opens one of Aiden's places (`aidenAppNavigation.open`).
    pub(super) fn open(&self, place: &str, stop: AbortSignal) -> BoxFuture<Result<String, String>> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.push(Command::Open { place: place.to_owned(), stop, reply });
        Box::pin(async move { answer.await.unwrap_or_else(|_| Ok("unavailable".to_owned())) })
    }

    /// Which frame Live last asked for; 0 until it looks.
    pub(super) fn frame(&self) -> u64 {
        self.frame.load(Ordering::SeqCst)
    }

    fn id(&self, key: &str) -> u64 {
        let mut ids = locked(&self.ids);
        let next = ids.len() as u64 + 10;
        *ids.entry(key.to_owned()).or_insert(next)
    }

    fn notify_navigation(&self) {
        let listeners: Vec<Listener> =
            locked(&self.listeners).iter().map(|(_, listener)| Arc::clone(listener)).collect();
        for listener in listeners {
            listener();
        }
    }
}

/// One Live session's port. Closing it ends that session's reach and no other's.
pub(super) struct Port {
    bridge: Arc<Bridge>,
    closed: Arc<AtomicBool>,
}

impl Port {
    pub(super) fn attach(bridge: &Arc<Bridge>) -> Arc<dyn AidenAppControlPort> {
        Arc::new(Self { bridge: Arc::clone(bridge), closed: Arc::default() })
    }

    fn ask<T>(&self, command: impl FnOnce(SyncSender<Result<T, String>>) -> Command) -> Result<T, String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("closed".to_owned());
        }
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.bridge.push(command(reply));
        answer.recv_timeout(ANSWER_TIMEOUT).map_err(|error| error.to_string())?
    }
}

impl AidenAppControlPort for Port {
    fn look(&self, focus: Option<&str>, mark_new: bool) -> Result<AidenScreen, String> {
        self.look_within(focus, mark_new, AIDEN_SCREEN_LIMITS)
    }
    fn look_within(
        &self,
        focus: Option<&str>,
        mark_new: bool,
        limits: AidenScreenLimits,
    ) -> Result<AidenScreen, String> {
        self.ask(|reply| Command::Look { focus: focus.map(str::to_owned), mark_new, limits, reply })
    }
    fn act(
        &self,
        element: &AidenScreenElement,
        request: &AidenPageActionRequest,
    ) -> Result<AidenPageActionResult, String> {
        self.act_unless(element, request, &AbortSignal::new())
    }
    fn act_unless(
        &self,
        element: &AidenScreenElement,
        request: &AidenPageActionRequest,
        stop: &AbortSignal,
    ) -> Result<AidenPageActionResult, String> {
        if stop.is_aborted() {
            return Err("aborted".to_owned());
        }
        self.ask(|reply| {
            Command::Act(Box::new(Act {
                element: element.clone(),
                request: request.clone(),
                stop: stop.clone(),
                closed: Arc::clone(&self.closed),
                asked: aiden_core::SystemClock::new(),
                reply,
                stage: Stage::Check,
                frames: 0,
            }))
        })
    }
    fn on_navigate(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let id = self.bridge.next_listener.fetch_add(1, Ordering::SeqCst) + 1;
        locked(&self.bridge.listeners).push((id, Arc::from(listener)));
        let bridge = Arc::clone(&self.bridge);
        Box::new(move || {
            locked(&bridge.listeners).retain(|(current, _)| *current != id);
        })
    }
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------------------------
// Reading the window.

/// What the accessibility tree says about one element, with the guard Live reads for it.
struct Seen {
    element: AidenWindowElement,
    /// Its role as Live names it.
    role: String,
    /// The scroll view it sits in, with how far that is scrolled.
    scroll: Option<(String, f64)>,
    clickable: bool,
    popup: bool,
    read_only: bool,
}

/// Where Live may act. Everything else in the window is the user's.
#[derive(Clone, Copy, PartialEq)]
enum Area {
    /// Nothing here is known to be safe: dialogs, menus, panels and cards.
    Unknown,
    /// The sidebar, the top bar and Settings' own navigation.
    Navigation,
    /// The composer and the rows above it, where only the listed controls are safe.
    Composer,
    /// A Settings page, by its section.
    Page(SettingsSection),
}

impl Area {
    /// The area that starts at the element keyed `key`.
    fn starting_at(key: &str, section: SettingsSection) -> Option<Self> {
        match key {
            "shell-sidebar" | "chat-top-bar" | "leading-cluster" | "settings-sidebar-scroll" => Some(Self::Navigation),
            "settings-sidebar-toggle" | "settings-history-back" | "settings-history-forward" => Some(Self::Navigation),
            "composer-live-host" => Some(Self::Composer),
            aiden_feature_settings::shell::CONTENT_KEY => Some(Self::Page(section)),
            _ => None,
        }
    }
}

/// The untrusted region an element starts, whose words Live never reads (`data-live-content`).
fn content_kind(role: &str, key: &str) -> Option<&'static str> {
    match key {
        "environment-browser-panel" | "browser-floating" => Some("web"),
        "environment-panel-content" => Some("artifact"),
        _ if role == "log" => Some("chat"),
        _ => None,
    }
}

/// The ARIA role Live knows for an AccessKit one.
fn live_role(role: &str) -> &str {
    match role {
        "text-input"
        | "multiline-text-input"
        | "password-input"
        | "email-input"
        | "number-input"
        | "phone-number-input"
        | "url-input" => "textbox",
        "search-input" => "searchbox",
        "default-button" | "disclosure-triangle" => "button",
        "radio-button" => "radio",
        "check-box" => "checkbox",
        "combo-box" | "editable-combo-box" => "combobox",
        "list-box-option" | "menu-list-option" => "option",
        "menu-item" => "menuitem",
        "menu-item-check-box" => "menuitemcheckbox",
        "menu-item-radio" => "menuitemradio",
        "tree-item" => "treeitem",
        "spin-button" => "spinbutton",
        "alert-dialog" => "alertdialog",
        "content-info" => "contentinfo",
        other => other,
    }
}

fn words(name: &str) -> impl Iterator<Item = String> + '_ {
    name.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|word| !word.is_empty()).map(str::to_lowercase)
}

/// Names that ask for a permission (`PERMISSION_NAME_PATTERN`): the pattern anchors only the start
/// of each word, so "Allowed" and "pairing" match too.
fn asks_for_permission(name: &str) -> bool {
    const STARTS: &[&str] = &["allow", "enable", "grant", "trust", "approve", "pair", "permit"];
    name.to_lowercase().contains("full access")
        || words(name).any(|word| STARTS.iter().any(|start| word.starts_with(start)))
}

/// React marks every destructive button `confirm`. Rune's buttons carry no such mark, so a name that
/// says the control takes something away asks the user first.
fn takes_something_away(name: &str) -> bool {
    const TAKES: &[&str] =
        &["delete", "remove", "erase", "clear", "forget", "revoke", "reset", "discard", "archive", "uninstall"];
    words(name).any(|word| TAKES.contains(&word.as_str()))
}

struct Around {
    parent: Option<u64>,
    area: Area,
    dialog: Option<String>,
    scroll: Option<(String, f64)>,
}

struct Reader<'a> {
    rt: &'a Runtime<App>,
    bridge: &'a Bridge,
    section: SettingsSection,
    keys: HashMap<String, usize>,
    nameless: HashMap<String, usize>,
    regions: usize,
    out: Vec<Seen>,
}

fn text_of<'v>(node: &'v Value, field: &str) -> &'v str {
    node.get(field).and_then(Value::as_str).unwrap_or_default()
}

fn children(node: &Value) -> &[Value] {
    node.get("children").and_then(Value::as_array).unwrap_or_default()
}

fn count_keys(node: &Value, keys: &mut HashMap<String, usize>) {
    let key = text_of(node, "key");
    if !key.is_empty() {
        *keys.entry(key.to_owned()).or_default() += 1;
    }
    for child in children(node) {
        count_keys(child, keys);
    }
}

impl Reader<'_> {
    /// The element a drawn point of `key` hits, with the guards around it. None while it is scrolled
    /// or clipped out of view.
    fn pick(&self, key: &str, node: &Value) -> Option<Picked> {
        let bounds: Vec<f32> =
            node.get("bounds")?.as_array()?.iter().filter_map(Value::as_f64).map(|value| value as f32).collect();
        let [x, y, w, h] = bounds[..] else { return None };
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let inset = (w.min(h) / 4.0).min(3.0);
        // Hover-only buttons are drawn transparent and are real controls all the same.
        let pick = Pick::new().transparent(true);
        [(x + w / 2.0, y + h / 2.0), (x + inset, y + inset), (x + w - inset, y + h - inset)]
            .into_iter()
            .find_map(|(x, y)| self.rt.element_at_in_with(key, x, y, pick))
    }

    fn read(&mut self, node: &Value, around: &Around) {
        let ak_role = text_of(node, "role");
        let key = text_of(node, "key");
        let name = text_of(node, "name");
        let role = live_role(ak_role);
        let mut inside = Around {
            parent: around.parent,
            area: Area::starting_at(key, self.section).unwrap_or(around.area),
            dialog: around.dialog.clone(),
            scroll: around.scroll.clone(),
        };
        if let Some(scrolled) = node.get("scroll").and_then(|scroll| scroll.index(1)).and_then(Value::as_f64)
            && !key.is_empty()
        {
            inside.scroll = Some((key.to_owned(), scrolled));
        }
        if let Some(kind) = content_kind(role, key) {
            let count = if kind == "chat" { children(node).len() } else { 0 };
            self.regions += 1;
            let id = self.bridge.id(&format!("region|{key}|{}", self.regions));
            self.out.push(Seen::around(AidenWindowElement {
                id,
                parent: around.parent,
                role: role.to_owned(),
                visible: true,
                region: Some(AidenContentRegionFacts { kind: kind.to_owned(), count, group: self.regions }),
                ..AidenWindowElement::default()
            }));
            return;
        }
        let dialog = matches!(role, "dialog" | "alertdialog");
        if dialog {
            inside.area = Area::Unknown;
            inside.dialog = Some(name.to_owned());
        }
        if matches!(role, "menu" | "listbox") && !key.is_empty() && self.section_list(key).is_none() {
            inside.area = Area::Unknown;
        }
        let control = is_control(role);
        if control || dialog || matches!(role, "heading" | "alert") || is_landmark(role) {
            let seen = if control {
                self.control(node, key, role, name, &inside)
            } else {
                // A container needs no number of its own, only a stable place for what is in it.
                let nth = self.nameless.entry(format!("{role}|{key}|{name}")).or_default();
                *nth += 1;
                let id = self.bridge.id(&format!("{role}|{key}|{name}|{nth}"));
                inside.parent = Some(id);
                Seen::around(AidenWindowElement {
                    id,
                    parent: around.parent,
                    role: role.to_owned(),
                    name: name.to_owned(),
                    visible: true,
                    ..AidenWindowElement::default()
                })
            };
            self.out.push(seen);
        }
        for child in children(node) {
            self.read(child, &inside);
        }
    }

    /// A Settings page's own open choice list: picking an option there is the page's own control.
    fn section_list(&self, key: &str) -> Option<SettingsSection> {
        (LIVE_SAFE_TOGGLE_SECTIONS.contains(&self.section) && key.starts_with("appearance-")).then_some(self.section)
    }

    fn control(&mut self, node: &Value, key: &str, role: &str, name: &str, at: &Around) -> Seen {
        let states: HashSet<&str> =
            node.get("states").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let ak_role = text_of(node, "role");
        // A key names one control; without one, or with two, Live cannot be sure which it would use.
        let certain = self.keys.get(key) == Some(&1);
        let picked = if certain { self.pick(key, node) } else { None };
        let secret =
            ak_role == "password-input" || picked.as_ref().is_some_and(|hit| self.rt.element_is_secure(hit.path()));
        let toggle = matches!(role, "switch" | "checkbox" | "menuitemcheckbox");
        let tab = role == "tab" && key.starts_with("settings-tabs-");
        let allowed = match at.area {
            Area::Unknown => false,
            Area::Navigation => !toggle,
            Area::Composer => !toggle && super::composer_controls::live_may_use(key, name),
            Area::Page(_) if tab => true,
            Area::Page(section) => {
                user_only(section).is_none() && (!toggle || LIVE_SAFE_TOGGLE_SECTIONS.contains(&section))
            }
        };
        let marked = picked.as_ref().and_then(picked_any_live_guard);
        let guard = if !certain
            || secret
            || !allowed
            || marked == Some("you")
            || (!tab && asks_for_permission(name))
            || at.dialog.as_deref().is_some_and(asks_for_permission)
        {
            Some("you")
        } else if marked == Some("confirm") || takes_something_away(name) {
            Some("confirm")
        } else {
            None
        };
        let fingerprint = if key.is_empty() {
            let nth = self.nameless.entry(format!("{role}||{name}")).or_default();
            *nth += 1;
            format!("{role}||{name}|{nth}")
        } else if certain {
            key.to_owned()
        } else {
            let nth = self.nameless.entry(format!("twin|{key}")).or_default();
            *nth += 1;
            format!("{key}|{nth}")
        };
        let toggled = if states.contains("checked") {
            Some(true)
        } else if states.contains("unchecked") {
            Some(false)
        } else {
            None
        };
        let pressable = role == "button";
        let expanded = if states.contains("expanded") {
            Some(true)
        } else if states.contains("collapsed") {
            Some(false)
        } else {
            None
        };
        let value = node.get("value").and_then(Value::as_str).filter(|value| !value.is_empty());
        Seen {
            element: AidenWindowElement {
                id: self.bridge.id(&fingerprint),
                parent: at.parent,
                role: role.to_owned(),
                name: name.to_owned(),
                value: value.map(str::to_owned),
                checked: if pressable { None } else { toggled },
                mixed: states.contains("mixed"),
                pressed: if pressable { toggled } else { None },
                expanded,
                selected: (states.contains("selected") || text_of(node, "current") == "page").then_some(true),
                disabled: states.contains("disabled"),
                focused: states.contains("focused"),
                guard: guard.map(str::to_owned),
                visible: picked.is_some(),
                content: None,
                region: None,
                key: fingerprint,
                secret,
            },
            role: role.to_owned(),
            scroll: at.scroll.clone(),
            clickable: node
                .get("actions")
                .and_then(Value::as_array)
                .is_some_and(|actions| actions.iter().any(|action| action.as_str() == Some("click"))),
            popup: node.get("hasPopup").is_some() || role == "combobox",
            read_only: states.contains("read-only"),
        }
    }
}

impl Seen {
    /// A dialog, landmark, heading or region: something to find controls by.
    fn around(element: AidenWindowElement) -> Self {
        Self { role: element.role.clone(), element, scroll: None, clickable: false, popup: false, read_only: false }
    }
}

fn is_control(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "checkbox"
            | "switch"
            | "radio"
            | "combobox"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "option"
            | "tab"
            | "slider"
            | "spinbutton"
            | "textbox"
            | "searchbox"
            | "treeitem"
    )
}

fn is_landmark(role: &str) -> bool {
    matches!(role, "navigation" | "main" | "complementary" | "banner" | "contentinfo" | "region" | "form" | "search")
}

fn read_window(rt: &Runtime<App>, bridge: &Bridge) -> Vec<Seen> {
    let tree = rt.accessibility_json();
    let mut keys = HashMap::new();
    count_keys(&tree, &mut keys);
    let mut reader = Reader {
        rt,
        bridge,
        section: rt.state.settings_ui.section,
        keys,
        nameless: HashMap::new(),
        regions: 0,
        out: Vec::new(),
    };
    reader.read(&tree, &Around { parent: None, area: Area::Unknown, dialog: None, scroll: None });
    reader.out
}

/// `App::on_frame_drawn`: answers the looks and checks the actions waiting for this frame.
pub fn observe(rt: &Runtime<App>) {
    let bridge = &rt.state.live.app_control_bridge;
    let waiting = std::mem::take(&mut *locked(&bridge.waiting));
    if waiting.is_empty() {
        return;
    }
    let window = read_window(rt, bridge);
    for command in waiting {
        match command {
            Command::Look { focus, mark_new, limits, reply } => {
                let elements: Vec<AidenWindowElement> = window.iter().map(|seen| seen.element.clone()).collect();
                let mut seen = locked(&bridge.seen);
                let previous = if mark_new { seen.as_ref() } else { None };
                let screen =
                    build_aiden_screen_from_elements("Aiden", &elements, focus.as_deref(), Some(limits), previous);
                *seen = Some(screen.signatures.clone());
                reply.send(Ok(screen)).ok();
            }
            Command::Act(mut act) => {
                if act.over() {
                    act.reply.send(Err("aborted".to_owned())).ok();
                    continue;
                }
                act.frames += 1;
                match next(&mut act, &window) {
                    Next::Answer(result) => {
                        act.reply.send(Ok(result)).ok();
                    }
                    Next::Step(step) => locked(&bridge.ready).push((act, step)),
                    Next::Wait => locked(&bridge.waiting).push(Command::Act(act)),
                }
            }
            Command::Open { .. } => {}
        }
    }
    if !locked(&bridge.ready).is_empty() || !locked(&bridge.waiting).is_empty() {
        bridge.wake.wake();
    }
}

// ---------------------------------------------------------------------------------------------
// Acting on it.

enum Next {
    Answer(AidenPageActionResult),
    Step(Step),
    Wait,
}

/// Frames a control gets to scroll into view or take the keyboard.
const SETTLE_FRAMES: u32 = 90;

fn result(status: &str) -> AidenPageActionResult {
    AidenPageActionResult { status: status.to_owned(), checked: None, expanded: None, opened: None, moved: None }
}

/// A name as a look lists it: one line, cut to length.
fn listed_name(name: &str) -> String {
    ax_name(&CdpAxNode { name: Some(name.to_owned()), ..CdpAxNode::default() })
}

/// The rules `AIDEN_PAGE_ACTION_SOURCE` checks right before it acts, on the frame just drawn.
fn next(act: &mut Act, window: &[Seen]) -> Next {
    let found = window.iter().find(|seen| is_control(&seen.role) && seen.element.key == act.element.key);
    if let Stage::Used { opens, scroll_from } = act.stage {
        let mut done = result("done");
        if let Some(seen) = found {
            done.checked = seen.element.checked;
            done.expanded = seen.element.expanded;
            done.moved = scroll_from.map(|from| seen.scroll.as_ref().is_some_and(|(_, now)| (now - from).abs() > 0.5));
        }
        done.opened = opens.then_some(true);
        return Next::Answer(done);
    }
    let Some(seen) = found
        .filter(|seen| seen.element.role == act.element.role && listed_name(&seen.element.name) == act.element.name)
    else {
        return Next::Answer(result("gone"));
    };
    let guard = seen.element.guard.as_deref();
    if guard == Some("you") || act.element.guard.as_deref() == Some("you") {
        return Next::Answer(result("you"));
    }
    // The look said it waits for the user's OK, or it does now.
    if (guard == Some("confirm") || act.element.guard.as_deref() == Some("confirm")) && !act.request.confirmed {
        return Next::Answer(result("confirm"));
    }
    if seen.element.disabled {
        return Next::Answer(result("disabled"));
    }
    if !seen.element.visible {
        // Its guard can only be read where it is drawn.
        if act.stage == Stage::Check {
            act.enter(Stage::Scrolling);
            return Next::Step(Step::ScrollTo);
        }
        return if act.frames > SETTLE_FRAMES { Next::Answer(result("gone")) } else { Next::Wait };
    }
    let text = act.request.text.clone().unwrap_or_default();
    let field = matches!(seen.role.as_str(), "textbox" | "searchbox");
    if act.request.action == "scroll" {
        let Some((view, from)) = seen.scroll.clone() else {
            return Next::Answer(AidenPageActionResult { moved: Some(false), ..result("done") });
        };
        return Next::Step(Step::Scroll { view, direction: text.trim().to_lowercase(), from });
    }
    if act.request.action == "type" && seen.element.key == aiden_feature_composer::COMPOSER_INPUT_KEY {
        return Next::Step(Step::Message(text));
    }
    let press = || vec![typed(" ")];
    let (keys, opens) = match act.request.action.as_str() {
        "press" if field => (Vec::new(), false),
        "press" if seen.clickable => (press(), false),
        "toggle"
            if matches!(seen.role.as_str(), "checkbox" | "switch" | "radio" | "menuitemcheckbox" | "menuitemradio") =>
        {
            (press(), false)
        }
        "type" if field && seen.read_only => return Next::Answer(result("readonly")),
        "type" if field => {
            let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let all = KeyEvent {
                key: Key::Command('a'),
                mods: Mods { cmd: true, ctrl: !cfg!(target_os = "macos"), ..Mods::default() },
            };
            let then = if line.is_empty() { key(Key::Backspace) } else { typed(&line) };
            (vec![all, then], false)
        }
        "select"
            if matches!(
                seen.role.as_str(),
                "option" | "menuitem" | "menuitemradio" | "menuitemcheckbox" | "tab" | "radio" | "treeitem"
            ) =>
        {
            (press(), false)
        }
        "select" if seen.popup && seen.clickable => (press(), true),
        "key" => match act.request.key.as_deref().and_then(named_key) {
            // A web button answers Enter as it does Space.
            Some(Key::Enter) if seen.clickable && !field => (press(), false),
            Some(named) => (vec![key(named)], false),
            None => return Next::Answer(result("unsupported")),
        },
        _ => return Next::Answer(result("unsupported")),
    };
    if seen.element.focused {
        return Next::Step(Step::Keys { keys, opens });
    }
    if act.stage != Stage::Focusing {
        act.enter(Stage::Focusing);
        return Next::Step(Step::Focus);
    }
    if act.frames > SETTLE_FRAMES { Next::Answer(result("unsupported")) } else { Next::Wait }
}

fn key(key: Key) -> KeyEvent {
    KeyEvent { key, mods: Mods::default() }
}

fn typed(text: &str) -> KeyEvent {
    key(Key::Text(text.to_owned()))
}

/// `AIDEN_PAGE_KEYS`.
fn named_key(name: &str) -> Option<Key> {
    Some(match name {
        "Enter" => Key::Enter,
        "Escape" => Key::Escape,
        "Tab" => Key::Tab,
        "Space" => Key::Text(" ".to_owned()),
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        _ => return None,
    })
}

fn take_step(app: &mut App, bridge: &Bridge, mut act: Box<Act>, step: Step, tx: &mut Tx) {
    // The user may have taken over since the frame that allowed this.
    if act.over() {
        act.reply.send(Err("aborted".to_owned())).ok();
        return;
    }
    let target = act.element.key.clone();
    match step {
        Step::ScrollTo => tx.scroll_into_view(target),
        Step::Focus => {
            // Moving on would throw away an open file's edits: the user has to settle that first.
            if super::navigation_blocked(app) && target != aiden_feature_composer::COMPOSER_INPUT_KEY {
                act.reply.send(Ok(result("disabled"))).ok();
                return;
            }
            tx.focus(target, false);
        }
        Step::Keys { keys, opens } => {
            if !tx.focus_within(&target) {
                // Something else took the keyboard, and these keys would go there.
                act.reply.send(Ok(result("gone"))).ok();
                return;
            }
            app.live.live_keys = keys.len();
            for event in keys {
                tx.send_key(event);
            }
            act.enter(Stage::Used { opens, scroll_from: None });
        }
        Step::Message(text) => {
            if app.composer.sending || !app.live.settings.chat_access {
                let status = if app.composer.sending { "disabled" } else { "you" };
                act.reply.send(Ok(result(status))).ok();
                return;
            }
            // A model wrote this, so it is words: the box opens and runs no command for it.
            app.composer.put_back(&text, false);
            ComposerHost::persist_draft(app, &text);
            app.sync();
            act.enter(Stage::Used { opens: false, scroll_from: None });
        }
        Step::Scroll { view, direction, from } => {
            match direction.as_str() {
                "top" => tx.scroll_to_instant(view, 0.0, 0.0),
                "bottom" => tx.scroll_to_bottom_instant(view),
                "up" => tx.scroll_page(view, -1),
                _ => tx.scroll_page(view, 1),
            }
            act.enter(Stage::Used { opens: false, scroll_from: Some(from) });
        }
    }
    locked(&bridge.waiting).push(Command::Act(act));
}

fn open(app: &mut App, place: &str) -> Result<String, String> {
    if super::navigation_blocked(app) {
        return Ok("blocked".to_owned());
    }
    let result = app.request_app_navigation(place).map_err(|error| format!("{error:?}"))?;
    Ok(match result.status {
        NavigationStatus::Opened => "opened",
        NavigationStatus::Blocked => "blocked",
        _ => "unavailable",
    }
    .to_owned())
}

/// Runs the steps the last frame allowed, takes new commands and reports navigation. Returns whether
/// the window has to draw again.
pub(super) fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let bridge = Arc::clone(&app.live.app_control_bridge);
    // Keys Live sent were heard as its handler ended. Any key from here on is the user's.
    app.live.live_keys = 0;
    app.composer.driven = false;
    let mut changed = false;
    for (act, step) in std::mem::take(&mut *locked(&bridge.ready)) {
        changed = true;
        take_step(app, &bridge, act, step, tx);
    }
    let commands: Vec<Command> = locked(&bridge.queue).drain(..).collect();
    for command in commands {
        match command {
            Command::Open { place, stop, reply } => {
                let outcome = if stop.is_aborted() {
                    Err("aborted".to_owned())
                } else {
                    changed = true;
                    open(app, &place)
                };
                reply.send(outcome).ok();
            }
            command => locked(&bridge.waiting).push(command),
        }
    }
    if !locked(&bridge.waiting).is_empty() {
        bridge.frame.fetch_add(1, Ordering::SeqCst);
        changed = true;
    }
    let key = format!("{:?}|{}", app.route(), app.settings_ui.section.id());
    let moved = locked(&bridge.last_route).replace(key.clone()).is_some_and(|previous| previous != key);
    if moved {
        bridge.notify_navigation();
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look_on_a_thread(port: &Arc<dyn AidenAppControlPort>) -> std::thread::JoinHandle<Result<AidenScreen, String>> {
        let port = Arc::clone(port);
        std::thread::spawn(move || port.look(None, false))
    }

    /// `AidenAppControlPort.close` ends one session. The next one has to see the window again.
    #[test]
    fn a_closed_session_leaves_the_next_one_its_window() {
        let bridge = Bridge::new(WakeSlot::default());
        let first = Port::attach(&bridge);
        first.close();
        assert_eq!(first.look(None, false).unwrap_err(), "closed");
        assert!(locked(&bridge.queue).is_empty());

        let second = Port::attach(&bridge);
        let looking = look_on_a_thread(&second);
        let command = loop {
            if let Some(command) = locked(&bridge.queue).pop_front() {
                break command;
            }
            std::thread::yield_now();
        };
        let Command::Look { reply, .. } = command else { panic!("the second session looks") };
        reply.send(Ok(AidenScreen { text: "Aiden".to_owned(), ..AidenScreen::default() })).unwrap();
        assert_eq!(looking.join().unwrap().unwrap().text, "Aiden");
    }

    /// `LIVE_USER_ONLY_SECTIONS`: Live can never change its own settings, keys, approvals,
    /// BotBubbles, or Experiments (matches `origin/main` `settings-view.tsx`).
    #[test]
    fn live_never_gets_its_own_settings_or_the_users_secrets() {
        for section in [
            S::Providers,
            S::AgentSlider,
            S::Websearch,
            S::ImageGeneration,
            S::About,
            S::Voice,
            S::Tts,
            S::GeminiLive,
            S::ComputerUse,
            S::Approvals,
            S::AppControls,
            S::RemoteAccess,
            S::PeerHosts,
            S::OtherApps,
            S::Bots,
            S::BotBubbles,
            S::BotComputers,
            S::Simulator,
            S::Mcp,
            S::ScheduledTasks,
            S::Limits,
            S::SubagentModels,
            S::Subagents,
            S::SubagentWatchdog,
            S::Hooks,
            S::Notifications,
            S::Experiments,
            S::Storage,
        ] {
            assert_eq!(user_only(section), Some("you"), "{section:?}");
        }
        for section in [S::Appearance, S::Links, S::Memory, S::Skills, S::Shortcut] {
            assert_eq!(user_only(section), None, "{section:?}");
        }
    }
}

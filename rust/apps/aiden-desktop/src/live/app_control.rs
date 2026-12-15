//! The window port Aiden Live uses to look at and move through Aiden.
//!
//! Live's provider runs on its own thread and the window belongs to the UI thread, so a look or an
//! action is a command the next `poll` answers. React numbers every control in the page; here Live
//! gets a fixed list: the Settings button, Settings' pages and tabs, and the message box. Every
//! action builds that list again and finds the control in it, so a control that went away, moved to
//! another page or became the user's own since the look is never pressed.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_feature_composer::ComposerHost;
use aiden_feature_settings::SettingsHost;
use aiden_json::Value;
use aiden_live::gemini_live::app_control::provider::{
    AidenAppControlPort, AidenPageActionRequest, AidenPageActionResult,
};
use aiden_live::gemini_live::app_control::screen::{
    AIDEN_SCREEN_LIMITS, AidenElementFacts, AidenScreen, AidenScreenElement, AidenScreenLimits, BuildAidenScreenInput,
    CdpAxNode, build_aiden_screen,
};
use aiden_live::live_session_bus::BoxFuture;
use aiden_live::signal::AbortSignal;
use aiden_settings_core::section::{available_settings_pages, settings_tab_label};
use aiden_settings_core::{SettingsSection, SettingsSection as S};
use aiden_shell_core::app_navigation::NavigationStatus;
use aiden_shell_core::route::Route;
use rune::Tx;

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
    S::Telegram,
    S::Bots,
    S::BotComputers,
    S::Simulator,
    S::Mcp,
    S::ScheduledTasks,
    S::Limits,
    S::SubagentModels,
    S::Subagents,
    S::SubagentWatchdog,
    S::Hooks,
    S::Storage,
];

/// The guard every control in a section carries (`SettingsLiveGuard`).
pub fn user_only(section: SettingsSection) -> Option<&'static str> {
    LIVE_USER_ONLY_SECTIONS.contains(&section).then_some("you")
}

enum Command {
    Look {
        focus: Option<String>,
        mark_new: bool,
        limits: AidenScreenLimits,
        reply: SyncSender<Result<AidenScreen, String>>,
    },
    Act {
        element: AidenScreenElement,
        request: AidenPageActionRequest,
        stop: AbortSignal,
        reply: SyncSender<Result<AidenPageActionResult, String>>,
    },
    Open {
        place: String,
        stop: AbortSignal,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
    },
}

type Listener = Arc<dyn Fn() + Send + Sync>;

/// What every session's port and the window share.
pub(super) struct Bridge {
    queue: Mutex<VecDeque<Command>>,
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
    closed: AtomicBool,
}

impl Port {
    pub(super) fn attach(bridge: &Arc<Bridge>) -> Arc<dyn AidenAppControlPort> {
        Arc::new(Self { bridge: Arc::clone(bridge), closed: AtomicBool::new(false) })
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
        self.ask(|reply| Command::Act { element: element.clone(), request: request.clone(), stop: stop.clone(), reply })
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
// The window's list of controls.

#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// Text, or a control only the user may use.
    Nothing,
    Section(SettingsSection),
    Home,
    Message,
}

struct Control {
    role: &'static str,
    name: String,
    key: String,
    state: Option<(&'static str, bool)>,
    value: Option<String>,
    guard: Option<&'static str>,
    action: Use,
}

impl Control {
    fn new(role: &'static str, name: impl Into<String>, key: impl Into<String>, action: Use) -> Self {
        Self { role, name: name.into(), key: key.into(), state: None, value: None, guard: None, action }
    }

    fn guard(mut self, guard: Option<&'static str>) -> Self {
        self.guard = guard;
        self
    }

    fn state(mut self, name: &'static str, on: bool) -> Self {
        self.state = Some((name, on));
        self
    }
}

fn controls(app: &App) -> Vec<Control> {
    // A dialog covers the window, and everything in one (onboarding, keys, confirmations) is the
    // user's to answer.
    if app.modal_open() {
        return vec![Control::new("heading", "A dialog is open. The user has to answer it.", "dialog", Use::Nothing)];
    }
    match app.route() {
        Route::Settings { .. } => settings_controls(app),
        route => {
            let mut out =
                vec![Control::new("button", "Settings", "sidebar-settings", Use::Section(SettingsSection::Providers))];
            if matches!(route, Route::Home | Route::Chat { .. }) && crate::peers::active_peer_route(app).is_none() {
                out.extend(composer_controls(app));
            }
            out
        }
    }
}

fn composer_controls(app: &App) -> Vec<Control> {
    let approvals = ComposerHost::global_approval_mode(app).label();
    let mut message = Control::new("textbox", "Message Aiden", "composer-input", Use::Message);
    if app.live.settings.chat_access {
        message.value = Some(app.composer.edit.text.clone()).filter(|text| !text.is_empty());
    } else {
        // "Let Live use the open chat" is off: the message box is the user's (`composer.tsx`).
        message = message.guard(Some("you"));
    }
    let mut out = vec![
        Control::new("button", format!("Approvals: {approvals}. Show options."), "composer-approvals", Use::Nothing)
            .guard(Some("you")),
        message,
    ];
    if app.live.live_button_visible() {
        let name = if app.live.composer.needs_setup { "Set up Aiden Live" } else { "Start Aiden Live" };
        out.push(Control::new("button", name, "composer-live-button", Use::Nothing).guard(Some("you")));
    }
    out
}

fn settings_controls(app: &App) -> Vec<Control> {
    let section = app.settings_ui.section;
    let pages = available_settings_pages(&app.settings_capabilities());
    let current = pages.iter().find(|page| page.tabs.contains(&section));
    let mut out = vec![
        Control::new("heading", "Settings", "settings", Use::Nothing),
        Control::new("button", "Back to app", "settings-back", Use::Home),
    ];
    for page in &pages {
        let Some(first) = page.tabs.first() else { continue };
        let selected = current.is_some_and(|current| current.id == page.id);
        out.push(
            Control::new("button", page.title, format!("settings-nav-{}", page.id.id()), Use::Section(*first))
                .state("selected", selected),
        );
    }
    let Some(current) = current else { return out };
    if current.tabs.len() > 1 {
        for tab in &current.tabs {
            out.push(
                Control::new("tab", settings_tab_label(*tab), format!("settings-tab-{}", tab.id()), Use::Section(*tab))
                    .state("selected", *tab == section),
            );
        }
    }
    out.push(Control::new(
        "heading",
        settings_tab_label(section),
        format!("settings-heading-{}", section.id()),
        Use::Nothing,
    ));
    if section == SettingsSection::GeminiLive {
        out.extend(live_settings_controls(app));
    }
    out
}

/// Aiden Live's own switches and buttons: Live sees them and can touch none.
fn live_settings_controls(app: &App) -> Vec<Control> {
    let live = &app.live;
    let guard = user_only(SettingsSection::GeminiLive);
    let mut switches = vec![("Aiden Live", "aidenLiveEnabled", live.enabled_ui)];
    if live.enabled_ui {
        switches.extend([
            ("Show Live in the send button", "aidenLiveButtonVisible", live.button_visible_ui),
            ("Let Live use the open chat", "aidenLiveChatAccess", live.settings.chat_access),
            ("Answer approvals by voice", "aidenLiveVoiceApprovals", live.settings.voice_approvals),
        ]);
    }
    let mut out: Vec<Control> = switches
        .into_iter()
        .map(|(name, key, on)| Control::new("switch", name, key, Use::Nothing).guard(guard).state("checked", on))
        .collect();
    if live.enabled_ui {
        out.push(Control::new("heading", "In Aiden", "live-in-aiden", Use::Nothing));
        out.push(
            Control::new("switch", "Let Live move through Aiden", "aidenLiveAppControl", Use::Nothing)
                .guard(guard)
                .state("checked", live.settings.app_control),
        );
        out.push(
            Control::new("button", "Manage Google Live model", "live-manage-providers", Use::Nothing).guard(guard),
        );
    }
    out
}

fn screen(app: &App, bridge: &Bridge, focus: Option<&str>, mark_new: bool, limits: AidenScreenLimits) -> AidenScreen {
    let controls = controls(app);
    let mut facts = HashMap::new();
    let mut nodes = vec![CdpAxNode {
        node_id: "root".to_owned(),
        role: Some("RootWebArea".to_owned()),
        name: Some("Aiden".to_owned()),
        ..CdpAxNode::default()
    }];
    for control in &controls {
        let id = bridge.id(&control.key);
        let node_id = format!("n{id}");
        facts.insert(
            id,
            AidenElementFacts {
                guard: control.guard.map(str::to_owned),
                secret: false,
                visible: true,
                content: None,
                key: control.key.clone(),
            },
        );
        nodes[0].child_ids.push(node_id.clone());
        nodes.push(CdpAxNode {
            node_id,
            role: Some(control.role.to_owned()),
            name: Some(control.name.clone()),
            value: control.value.clone(),
            properties: control.state.iter().map(|(name, on)| ((*name).to_owned(), Value::from(*on))).collect(),
            parent_id: Some("root".to_owned()),
            backend_dom_node_id: Some(id),
            ..CdpAxNode::default()
        });
    }
    let mut seen = locked(&bridge.seen);
    let screen = build_aiden_screen(BuildAidenScreenInput {
        nodes: &nodes,
        facts: &facts,
        regions: &HashMap::new(),
        focus,
        limits: Some(limits),
        previous: if mark_new { seen.as_ref() } else { None },
    });
    *seen = Some(screen.signatures.clone());
    screen
}

fn result(status: &str) -> AidenPageActionResult {
    AidenPageActionResult { status: status.to_owned(), checked: None, expanded: None, opened: None, moved: None }
}

fn act(
    app: &mut App,
    bridge: &Bridge,
    element: &AidenScreenElement,
    request: &AidenPageActionRequest,
    tx: &mut Tx,
) -> AidenPageActionResult {
    let now = controls(app).into_iter().find(|control| {
        bridge.id(&control.key) == element.backend_node_id
            && control.role == element.role
            && control.name == element.name
    });
    let Some(control) = now else { return result("gone") };
    if control.guard.is_some() || element.guard.is_some() {
        return result("you");
    }
    let route = match (request.action.as_str(), control.action) {
        ("press", Use::Section(section)) => Route::Settings { section: Some(section.id().to_owned()) },
        ("press", Use::Home) => Route::Home,
        ("press", Use::Message) => {
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
            return result("done");
        }
        ("type", Use::Message) => {
            let Some(text) = &request.text else { return result("unsupported") };
            if app.composer.sending {
                return result("disabled");
            }
            app.composer.edit = rune::TextEdit::new(text);
            ComposerHost::persist_draft(app, text);
            app.sync();
            return result("done");
        }
        ("type", _) => return result("readonly"),
        _ => return result("unsupported"),
    };
    if super::navigation_blocked(app) {
        return result("disabled");
    }
    app.navigate(route);
    result("done")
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

/// Answers Live's looks and actions and reports navigation. Returns whether the window changed.
pub(super) fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let bridge = Arc::clone(&app.live.app_control_bridge);
    let commands: Vec<Command> = locked(&bridge.queue).drain(..).collect();
    let mut changed = false;
    for command in commands {
        match command {
            Command::Look { focus, mark_new, limits, reply } => {
                reply.send(Ok(screen(app, &bridge, focus.as_deref(), mark_new, limits))).ok();
            }
            Command::Act { element, request, stop, reply } => {
                // The user may have taken over while this waited for the frame.
                let outcome = if stop.is_aborted() {
                    Err("aborted".to_owned())
                } else {
                    changed = true;
                    Ok(act(app, &bridge, &element, &request, tx))
                };
                reply.send(outcome).ok();
            }
            Command::Open { place, stop, reply } => {
                let outcome = if stop.is_aborted() {
                    Err("aborted".to_owned())
                } else {
                    changed = true;
                    open(app, &place)
                };
                reply.send(outcome).ok();
            }
        }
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

    /// `LIVE_USER_ONLY_SECTIONS`: Live can never change its own settings, keys or approvals.
    #[test]
    fn live_never_gets_its_own_settings_or_the_users_secrets() {
        for section in [S::GeminiLive, S::Voice, S::Providers, S::Approvals, S::RemoteAccess, S::Hooks, S::ComputerUse]
        {
            assert_eq!(user_only(section), Some("you"), "{section:?}");
        }
        for section in [S::Appearance, S::Links, S::Memory, S::Skills] {
            assert_eq!(user_only(section), None, "{section:?}");
        }
    }
}

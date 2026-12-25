//! Bot Computer tab & floating viewer (`renderer/main/bots/bot-computer-tab.tsx`),
//! wired directly to `aiden_bot_computers::shared` viewer/state types.

use std::collections::{BTreeMap, HashSet};

use aiden_bot_computers::shared::{
    BotComputerController, BotComputerPointer, BotComputerRunState, BotComputerStatus, BotComputerViewerRequest,
    bot_computer_state_label,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Key, KeyEvent, Tx, col, el, row, text};

use crate::browser_tab::BotPanelTab;

/// Actions emitted by the Computer tab & floating viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotComputerTabAction {
    OpenComputerCard,
    BackToActivity,
    StartComputer,
    TakeOver,
    GiveBack,
    FloatOverChat,
    DockInPanel,
    /// The person's first click, key or scroll on the screen while the Bot drives.
    ScreenInput,
    /// The person asked to reconnect a stopped screen stream.
    ReconnectScreen,
}

/// Calm status wording for the Computer overview card (`botComputerOverviewStatus`).
pub fn bot_computer_overview_status(comp: &BotComputerStatus) -> String {
    match comp.state {
        BotComputerRunState::Stopped => "Asleep".to_owned(),
        BotComputerRunState::Running => {
            if comp.controller == BotComputerController::Person {
                "You’re using it".to_owned()
            } else if let Some(place) = comp.queue_position {
                // What another Bot does there isn't this Bot's activity.
                format!("Waiting its turn (#{place})")
            } else {
                comp.activity
                    .as_deref()
                    .map(str::trim)
                    .filter(|activity| !activity.is_empty())
                    .unwrap_or("Running")
                    .to_owned()
            }
        }
        BotComputerRunState::Starting | BotComputerRunState::WaitingForSlot => "Starting…".to_owned(),
        BotComputerRunState::Stopping => "Going to sleep…".to_owned(),
        BotComputerRunState::Stale => "Needs reset".to_owned(),
    }
}

/// State machine for the Bot Computer tab, Activity overview card, float-over-chat window,
/// and phone-initiated handoff reveal (`bot-computer-tab.test.tsx`).
///
/// Network/privacy invariant (AGENTS.md):
/// - Restoring a saved Computer tab at launch NEVER starts the computer (`viewer_grant` not called with `start: true`).
/// - Only explicit person actions (clicking the Computer card from Activity, Start, or Open on a sign-in card) start it.
/// - Live screen grants use `start: false`.
#[derive(Debug, Clone)]
pub struct BotComputerTabState {
    pub bot_id: String,
    pub bot_name: String,
    /// Every Bot's name, to say who else is on a shared computer.
    pub bot_names: BTreeMap<String, String>,
    pub supported: bool,
    pub panel_open: bool,
    pub saved_tab: BotPanelTab,
    pub active_tab: BotPanelTab,
    pub computer: Option<BotComputerStatus>,
    pub pointer: Option<BotComputerPointer>,
    pub starting: bool,
    pub start_error: Option<String>,
    pub floating: bool,
    pub viewer_grants_requested: Vec<BotComputerViewerRequest>,
    pub seen_handoff_waits: HashSet<String>,
    pub focus_moved_to_panel: bool,
    /// False while the window/document is hidden; the screen pauses and releases its grant.
    pub document_visible: bool,
    /// Take over or Give back is on its way; the button waits for main's reply.
    pub control_busy: bool,
    /// Set when the live screen stream stopped updating; the overlay offers Reconnect.
    pub stream_error: Option<String>,
    /// The live screen is mounted and has asked for its grant.
    live_screen: bool,
}

impl BotComputerTabState {
    pub fn new(
        bot_id: impl Into<String>,
        bot_name: impl Into<String>,
        supported: bool,
        panel_open: bool,
        saved_tab: BotPanelTab,
    ) -> Self {
        let active_tab = if saved_tab == BotPanelTab::Computer { BotPanelTab::Activity } else { saved_tab };
        Self {
            bot_id: bot_id.into(),
            bot_name: bot_name.into(),
            bot_names: BTreeMap::new(),
            supported,
            panel_open,
            saved_tab,
            active_tab,
            computer: None,
            pointer: None,
            starting: false,
            start_error: None,
            floating: false,
            viewer_grants_requested: Vec::new(),
            seen_handoff_waits: HashSet::new(),
            focus_moved_to_panel: false,
            document_visible: true,
            control_busy: false,
            stream_error: None,
            live_screen: false,
        }
    }

    /// What the computer is called: its own name when Bots share it.
    fn computer_title(&self, comp: &BotComputerStatus) -> String {
        if comp.shared { comp.computer_name.clone() } else { format!("{}'s computer", self.bot_name) }
    }

    /// The other Bot whose turn it is: its name, or `None` inside when that isn't known.
    fn other_holder(&self, comp: &BotComputerStatus) -> Option<Option<&str>> {
        let holder = comp.active_bot_id.as_deref().filter(|id| *id != self.bot_id)?;
        Some(self.bot_names.get(holder).map(String::as_str))
    }

    /// Who drives the screen while a Bot does.
    fn driver<'a>(&'a self, comp: &BotComputerStatus) -> &'a str {
        self.other_holder(comp).map_or(self.bot_name.as_str(), |name| name.unwrap_or("Another Bot"))
    }

    /// Who has the shared computer, and this Bot's place in line for it.
    fn queue_message(&self, comp: &BotComputerStatus) -> Option<String> {
        let computer = &comp.computer_name;
        let holder = self.other_holder(comp);
        match (comp.queue_position, holder) {
            (Some(place), Some(holder)) => {
                Some(format!("Waiting for {} on {computer} (queue #{place})", holder.unwrap_or("another Bot")))
            }
            (Some(place), None) => Some(format!("Queued on {computer} (#{place})")),
            (None, Some(holder)) => Some(format!("{} is using {computer}", holder.unwrap_or("Another Bot"))),
            (None, None) => None,
        }
    }

    /// Asks for one viewer grant each time the live screen mounts. It never starts the computer.
    fn sync_live_screen(&mut self) {
        let running = self.computer.as_ref().is_some_and(|c| c.state == BotComputerRunState::Running);
        let shown = self.floating || (self.panel_open && self.active_tab == BotPanelTab::Computer);
        let mounted = self.supported && running && shown && self.document_visible && !self.starting;
        if mounted && !self.live_screen {
            self.stream_error = None;
            self.viewer_grants_requested.push(BotComputerViewerRequest { start: false });
        }
        self.live_screen = mounted;
    }

    /// The window/document became hidden or visible (`useDocumentVisible`): a hidden screen pauses.
    pub fn on_document_visible(&mut self, visible: bool) {
        self.document_visible = visible;
        self.sync_live_screen();
    }

    /// True while the live screen is actively mounted (visible and streaming).
    pub fn screen_active(&self) -> bool {
        self.live_screen
    }

    /// The stream reported an error; the screen offers Reconnect while keeping its overlays off.
    pub fn on_stream_error(&mut self, message: impl Into<String>) {
        self.stream_error = Some(message.into());
    }

    /// Reconnects a stopped stream: clears the error and asks for one fresh watch-only grant.
    pub fn reconnect_stream(&mut self) {
        if self.stream_error.take().is_some() && self.live_screen {
            self.live_screen = false;
            self.sync_live_screen();
        }
    }

    /// The person's first click, key or scroll while the Bot drives takes over without reaching
    /// the computer. Main interrupts the Bot's action, and its broadcast flips the tab the same way.
    pub fn on_screen_input(&mut self) {
        let bot_drives = self
            .computer
            .as_ref()
            .is_some_and(|c| c.state == BotComputerRunState::Running && c.controller == BotComputerController::Bot);
        if !bot_drives {
            return;
        }
        if let Some(c) = self.computer.as_mut() {
            c.controller = BotComputerController::Person;
            c.activity = None;
        }
        self.pointer = None;
    }

    /// Leaves the Computer view for Activity; a floating screen stays up.
    pub fn back_to_activity(&mut self) {
        self.active_tab = BotPanelTab::Activity;
        self.sync_live_screen();
    }

    /// Applies a `botComputers:changed` status update.
    pub fn on_computer_status(&mut self, computer: Option<BotComputerStatus>) {
        if !self.supported {
            return;
        }
        let prev_present = self.computer.is_some();
        self.computer = computer;
        match &self.computer {
            Some(c) => {
                if !prev_present && self.saved_tab == BotPanelTab::Computer {
                    // Restore saved Computer view WITHOUT starting the VM!
                    self.active_tab = BotPanelTab::Computer;
                }
                if c.state == BotComputerRunState::Running && self.starting {
                    self.starting = false;
                }
                if c.controller == BotComputerController::Person {
                    self.pointer = None;
                }
            }
            None => {
                if self.active_tab == BotPanelTab::Computer {
                    self.active_tab = BotPanelTab::Activity;
                }
                self.floating = false;
                self.starting = false;
                self.pointer = None;
            }
        }
        self.sync_live_screen();
    }

    /// Person explicitly clicks the Computer card from Activity: switches to Computer and starts it if stopped.
    pub fn open_from_activity(&mut self) {
        if !self.supported || self.computer.is_none() {
            return;
        }
        self.panel_open = true;
        self.active_tab = BotPanelTab::Computer;
        if self.computer.as_ref().is_some_and(|c| c.state == BotComputerRunState::Stopped) {
            self.start();
        }
        self.sync_live_screen();
    }

    /// Start or Try again: the person asks for the computer, one request at a time.
    pub fn start(&mut self) {
        if !self.supported || self.computer.is_none() || self.starting {
            return;
        }
        self.starting = true;
        self.start_error = None;
        self.viewer_grants_requested.push(BotComputerViewerRequest { start: true });
        self.sync_live_screen();
    }

    /// The start's grant arrived. The status broadcast says how far the computer is.
    pub fn finish_start(&mut self) {
        self.starting = false;
        self.sync_live_screen();
    }

    /// Main's reply to Take over or Give back: the computer as it now stands, or `None` when it
    /// was refused and the status must be read again.
    pub fn on_control_result(&mut self, computer: Option<BotComputerStatus>) {
        self.control_busy = false;
        if computer.is_some() {
            self.on_computer_status(computer);
        }
    }

    pub fn fail_start(&mut self, error: impl Into<String>) {
        self.starting = false;
        self.start_error = Some(error.into());
        self.sync_live_screen();
    }

    /// Person clicks "Take control of <Bot>’s computer" on a sign-in/action card: focus follows them to the panel.
    pub fn on_person_open_handoff(&mut self, wait_id: &str) {
        self.seen_handoff_waits.insert(wait_id.to_owned());
        self.panel_open = true;
        self.active_tab = BotPanelTab::Computer;
        self.focus_moved_to_panel = true;
        self.sync_live_screen();
    }

    /// Phone-initiated "Finish on your Mac": main handed control to person while a live (non-remembered)
    /// computer-targeted handoff waits -> brings Computer forward once without stealing focus.
    pub fn on_phone_handoff_takeover(&mut self, wait_id: &str, is_live_snapshot: bool) {
        if !is_live_snapshot || self.seen_handoff_waits.contains(wait_id) {
            return;
        }
        let person_holds = self
            .computer
            .as_ref()
            .is_some_and(|c| c.state == BotComputerRunState::Running && c.controller == BotComputerController::Person);
        if person_holds {
            self.seen_handoff_waits.insert(wait_id.to_owned());
            self.panel_open = true;
            self.active_tab = BotPanelTab::Computer;
            self.focus_moved_to_panel = false;
            self.sync_live_screen();
        }
    }

    /// Pointer overlay coordinates as percentages (`("25%", "75%")`), shown only while Bot drives.
    pub fn pointer_percent(&self) -> Option<(String, String)> {
        let comp = self.computer.as_ref()?;
        if comp.state != BotComputerRunState::Running || comp.controller != BotComputerController::Bot {
            return None;
        }
        let ptr = self.pointer?;
        if ptr.width <= 0.0 || ptr.height <= 0.0 {
            return None;
        }
        let left = (ptr.x / ptr.width) * 100.0;
        let top = (ptr.y / ptr.height) * 100.0;
        Some((format!("{left:.0}%"), format!("{top:.0}%")))
    }

    pub fn float_over_chat(&mut self) {
        self.floating = true;
        self.sync_live_screen();
    }

    pub fn dock_in_panel(&mut self) {
        self.floating = false;
        self.panel_open = true;
        self.active_tab = BotPanelTab::Computer;
        self.sync_live_screen();
    }
}

/// Renders the Activity tab's Computer overview card when the Bot has a computer.
pub fn bot_computer_activity_card<S: 'static>(
    state: &BotComputerTabState,
    on_action: crate::ActionCallback<S, BotComputerTabAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(comp) = &state.computer else {
        return el();
    };
    if !state.supported {
        return el();
    }
    let subtitle = bot_computer_overview_status(comp);
    Button::new("bot-computer-card", format!("{} · {subtitle}", state.computer_title(comp)))
        .size(Size::Small)
        .variant(Variant::Filled)
        .on_press(move |s: &mut S, _tx| on_action(s, BotComputerTabAction::OpenComputerCard))
        .build(p, t)
}

/// Renders the Bot Computer tab view and (when floating) the floating computer frame (`bot-computer-tab.test.tsx`).
pub fn bot_computer_tab_view<S: 'static>(
    state: &BotComputerTabState,
    on_action: crate::ActionCallback<S, BotComputerTabAction>,
    p: &Pal,
    t: &Type,
) -> El {
    if !state.supported {
        return el();
    }
    let Some(comp) = &state.computer else {
        return el();
    };

    let cb_back = on_action.clone();
    let mut panel = col().key("bot-computer-tab").gap(8.0).child(
        row()
            .items_center()
            .gap(8.0)
            .child(
                Button::new("bot-computer-back", format!("Back to {}", state.bot_name))
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_back(s, BotComputerTabAction::BackToActivity))
                    .build(p, t),
            )
            .child(text("Computer").font(t.strong).color(p.text)),
    );

    // The tab never streams at the same time as the floating screen.
    if !state.floating {
        if let Some(message) = state.queue_message(comp) {
            let accent = p.status(Tone::Accent);
            panel = panel.child(
                el().key("bot-computer-queue")
                    .role("status")
                    .px(12.0)
                    .py(8.0)
                    .radius(12.0)
                    .fill(accent.surface)
                    .child(text(message).font(t.small).color(accent.ink)),
            );
        }
        return panel.child(computer_body(state, comp, &on_action, false, p, t));
    }
    let cb_dock_tab = on_action.clone();
    panel = panel.child(
        col()
            .key("bot-computer-floating")
            .gap(6.0)
            .child(
                text(format!("{} is floating over the chat", state.computer_title(comp))).font(t.strong).color(p.text),
            )
            .child(
                Button::new("bot-computer-dock-tab", "Dock in this tab")
                    .size(Size::Small)
                    .variant(Variant::Muted)
                    .on_press(move |s: &mut S, _tx| cb_dock_tab(s, BotComputerTabAction::DockInPanel))
                    .build(p, t),
            ),
    );
    let cb_dock = on_action.clone();
    let cb_escape = on_action.clone();
    let float_frame = col()
        .key(format!("bot-computer-float-{}", state.bot_id))
        .role("region")
        .label(format!("{}'s computer", state.bot_name))
        .role_description("floating computer")
        .focusable(true)
        .on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Escape {
                cb_escape(s, BotComputerTabAction::DockInPanel);
                true
            } else {
                false
            }
        })
        .gap(6.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(text(format!("{}'s computer", state.bot_name)).font(t.strong).color(p.text))
                .child(
                    Button::new("bot-computer-dock", "Dock")
                        .aria_label(format!("Dock {}'s computer in the Bot panel", state.bot_name))
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_dock(s, BotComputerTabAction::DockInPanel))
                        .build(p, t),
                ),
        )
        .child(computer_body(state, comp, &on_action, true, p, t));
    col().gap(12.0).child(panel).child(float_frame)
}

/// The screen or its state; the tab and the floating screen both show this (`BotComputerView`).
fn computer_body<S: 'static>(
    state: &BotComputerTabState,
    comp: &BotComputerStatus,
    on_action: &crate::ActionCallback<S, BotComputerTabAction>,
    in_float: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let name = &state.bot_name;
    let banner = match comp.state {
        BotComputerRunState::Stopping | BotComputerRunState::WaitingForSlot => {
            Some(bot_computer_state_label(comp.state, name))
        }
        BotComputerRunState::Starting => Some(format!("Starting {name}'s computer…")),
        _ if state.starting => Some(format!("Starting {name}'s computer…")),
        _ => None,
    };
    if let Some(banner) = banner {
        return el().key("bot-computer-banner").role("status").child(text(banner).font(t.small).color(p.text2));
    }
    if comp.state == BotComputerRunState::Running {
        return render_live_screen(state, comp, on_action, in_float, p, t);
    }
    let stale = comp.state == BotComputerRunState::Stale;
    let name_badge = computer_name_badge(comp, p, t);
    let (title, why) = if stale {
        (
            format!("{name}'s computer didn't finish being made"),
            "Reset it in the Bot's profile to start again.".to_owned(),
        )
    } else {
        (format!("{name}'s computer is off"), format!("It starts when {name} needs it, or when you start it here."))
    };
    let mut body = col()
        .key("bot-computer-state")
        .gap(6.0)
        .child(row().child(name_badge))
        .child(text(title).font(t.strong).color(p.text))
        .child(text(why).font(t.small).color(p.text2));
    if let Some(error) = &state.start_error {
        body = body.child(
            el().key("bot-computer-start-error")
                .role("alert")
                .child(text(error.clone()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }
    if !stale {
        let cb = on_action.clone();
        body = body.child(
            Button::new("bot-computer-start", if state.start_error.is_some() { "Try again" } else { "Start" })
                .size(Size::Small)
                .variant(Variant::Filled)
                .on_press(move |s: &mut S, _tx| cb(s, BotComputerTabAction::StartComputer))
                .build(p, t),
        );
    }
    body
}

fn computer_name_badge(comp: &BotComputerStatus, p: &Pal, t: &Type) -> El {
    let color = if comp.shared { BadgeColor::Blue } else { BadgeColor::Gray };
    el().key("bot-computer-name").child(badge(comp.computer_name.clone(), color, false, p, t))
}

fn render_live_screen<S: 'static>(
    state: &BotComputerTabState,
    comp: &BotComputerStatus,
    on_action: &crate::ActionCallback<S, BotComputerTabAction>,
    in_float: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let person_drives = comp.controller == BotComputerController::Person;
    let owner = state.computer_title(comp);
    let driver = state.driver(comp);
    let screen_label = if person_drives {
        format!("{owner} screen. Click or drag to use the mouse; type to send keys while focused.")
    } else {
        format!("{owner} screen. {driver} is using it; click or type here to take over.")
    };
    let status_line = if person_drives {
        format!("You're using {}", owner)
    } else {
        comp.activity
            .as_deref()
            .map(str::trim)
            .filter(|activity| !activity.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}'s computer is running", state.bot_name))
    };

    let mut controls = row().gap(8.0);
    if person_drives {
        let cb = on_action.clone();
        controls = controls.child(
            Button::new("bot-computer-give-back", "Give back")
                .aria_label(if in_float { format!("Give back to {}", state.bot_name) } else { "Give back".to_owned() })
                .size(Size::Small)
                .disabled(state.control_busy)
                .on_press(move |s: &mut S, _tx| cb(s, BotComputerTabAction::GiveBack))
                .build(p, t),
        );
    } else {
        let cb = on_action.clone();
        controls = controls.child(
            Button::new("bot-computer-take-over", "Take over")
                .size(Size::Small)
                .disabled(state.control_busy)
                .on_press(move |s: &mut S, _tx| cb(s, BotComputerTabAction::TakeOver))
                .build(p, t),
        );
    }
    if !in_float {
        let cb = on_action.clone();
        controls = controls.child(
            Button::new("bot-computer-float-btn", "Float over chat")
                .size(Size::Small)
                .variant(Variant::Transparent)
                .on_press(move |s: &mut S, _tx| cb(s, BotComputerTabAction::FloatOverChat))
                .build(p, t),
        );
    }

    let stream_status = if state.stream_error.is_some() {
        "Disconnected".to_owned()
    } else if state.live_screen {
        if person_drives { format!("You're using {owner}") } else { format!("{driver} is using {owner}") }
    } else {
        "Connecting…".to_owned()
    };

    let mut screen = col()
        .key(format!("bot-computer-screen-{}", comp.vm_name))
        .role("application")
        .role_description("computer screen")
        .label(screen_label)
        .focusable(true)
        .gap(6.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(computer_name_badge(comp, p, t))
                .child(text(status_line).font(t.small).color(p.text2)),
        )
        .child(
            el().key("bot-computer-stream-status")
                .role("status")
                .child(text(stream_status).font(t.small).color(p.text3)),
        );

    // A lost stream covers these with Reconnect.
    let overlays = state.stream_error.is_none();
    if !person_drives && overlays {
        screen = screen
            .child(el().key("bot-computer-read-only").child(
                text(format!("{driver} is using it · Click or type to take over")).font(t.small).color(p.text2),
            ));
    }

    if let Some((left, top)) = state.pointer_percent().filter(|_| overlays) {
        screen = screen
            .child(el().key("bot-computer-pointer").role("img").label(format!("{} at {left}, {top}", state.bot_name)));
    }

    if state.stream_error.is_some() {
        let cb_reconnect = on_action.clone();
        let mut overlay = col()
            .key("bot-computer-stream-error")
            .gap(6.0)
            .child(text(format!("{owner}'s screen stopped updating.")).font(t.small).color(p.text2));
        overlay = overlay.child(
            Button::new("bot-computer-reconnect", "Reconnect")
                .size(Size::Small)
                .variant(Variant::Muted)
                .on_press(move |s: &mut S, _tx| cb_reconnect(s, BotComputerTabAction::ReconnectScreen))
                .build(p, t),
        );
        screen = screen.child(overlay);
    }

    // While the Bot drives, the person's first click or key takes over; shortcuts stay with Aiden.
    if !person_drives {
        let cb_press = on_action.clone();
        screen = screen.on_any_press(move |s: &mut S, _button, _event, _tx: &mut Tx| {
            cb_press(s, BotComputerTabAction::ScreenInput);
        });
        let cb_key = on_action.clone();
        screen = screen.on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Tab || ev.mods.cmd || ev.mods.ctrl {
                return false;
            }
            cb_key(s, BotComputerTabAction::ScreenInput);
            true
        });
    }

    screen.child(controls)
}

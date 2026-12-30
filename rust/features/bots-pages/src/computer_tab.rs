//! Bot Computer tab & floating viewer (`renderer/main/bots/bot-computer-tab.tsx`),
//! wired directly to `aiden_bot_computers::shared` viewer/state types.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use aiden_bot_computers::shared::{
    BotComputerController, BotComputerPointer, BotComputerRunState, BotComputerStatus, BotComputerViewerRequest,
    bot_computer_state_label,
};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::floating_player::{FloatingPlayer, FloatingPlayerPlace, floating_player};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Align, Drag, El, Icon, Key, Mods, Phase, Tx, WheelEvent, col, el, icon, row, text};

use crate::browser_tab::BotPanelTab;

/// Actions emitted by the Computer tab & floating viewer.
#[derive(Debug, Clone, PartialEq)]
pub enum BotComputerTabAction {
    StartComputer,
    TakeOver,
    GiveBack,
    FloatOverChat,
    DockInPanel,
    /// The floating screen closes; the tab shows it again.
    CloseFloating,
    /// The person's click, key or scroll on the screen. While the Bot drives, the first one takes
    /// over and goes no further.
    ScreenInput(BotComputerInput),
    /// The person asked to reconnect a stopped screen stream.
    ReconnectScreen,
}

/// What the person did on a computer's screen. Points are 0 to 1 across the picture.
#[derive(Debug, Clone, PartialEq)]
pub enum BotComputerInput {
    /// `phase` is `begin`, `move` or `end`.
    Pointer { phase: &'static str, x: f64, y: f64 },
    /// A character (`text:a`) or a `KeyboardEvent.code`, and the modifiers held with it.
    Key { code: String, ctrl: bool, alt: bool, shift: bool },
    /// Wheel travel in DOM pixels.
    Wheel { x: f64, y: f64, dx: f64, dy: f64 },
}

/// A Mac screen's shape until the first frame says otherwise (`BOT_COMPUTER_DEFAULT_SCREEN`).
pub const BOT_COMPUTER_DEFAULT_SCREEN: (u32, u32) = (1440, 900);

/// The newest frame of the live screen.
#[derive(Debug, Clone)]
pub struct BotComputerPicture {
    pub image: rune::Image,
    /// Width and height in pixels.
    pub size: (u32, u32),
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
    /// The live screen's newest frame, once one arrived.
    pub picture: Option<BotComputerPicture>,
    /// The size the screen was last drawn at, to place a wheel on it.
    screen_box: Rc<Cell<(f32, f32)>>,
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
            picture: None,
            screen_box: Rc::default(),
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
        if mounted != self.live_screen {
            self.picture = None;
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

    /// Whether the panel shows the Computer view now. Leaving it keeps a floating screen up.
    pub fn on_panel(&mut self, shows_computer: bool) {
        self.panel_open = shows_computer;
        if shows_computer {
            self.active_tab = BotPanelTab::Computer;
        }
        self.sync_live_screen();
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
    /// Returns whether it did.
    pub fn on_phone_handoff_takeover(&mut self, wait_id: &str, is_live_snapshot: bool) -> bool {
        if !is_live_snapshot || self.seen_handoff_waits.contains(wait_id) {
            return false;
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
        person_holds
    }

    /// Where the Bot last acted, 0 to 1 across the picture, while it drives.
    fn pointer_at(&self) -> Option<(f32, f32)> {
        let comp = self.computer.as_ref()?;
        if comp.state != BotComputerRunState::Running || comp.controller != BotComputerController::Bot {
            return None;
        }
        let ptr = self.pointer?;
        if ptr.width <= 0.0 || ptr.height <= 0.0 {
            return None;
        }
        let across = |at: f64, of: f64| (at / of).clamp(0.0, 1.0) as f32;
        Some((across(ptr.x, ptr.width), across(ptr.y, ptr.height)))
    }

    /// Pointer overlay coordinates as percentages (`("25%", "75%")`), shown only while Bot drives.
    pub fn pointer_percent(&self) -> Option<(String, String)> {
        let (left, top) = self.pointer_at()?;
        Some((format!("{:.0}%", left * 100.0), format!("{:.0}%", top * 100.0)))
    }

    /// Stops floating; the tab shows the screen again if it is open.
    pub fn close_floating(&mut self) {
        self.floating = false;
        self.sync_live_screen();
    }

    /// The screen's shape, for a frame that keeps it.
    pub fn screen_size(&self) -> (u32, u32) {
        self.picture.as_ref().map_or(BOT_COMPUTER_DEFAULT_SCREEN, |picture| picture.size)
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

/// What moves on a computer's views: the Bot's face where it last acted, and the working marks.
pub struct BotComputerMarks {
    pub avatar: El,
    pub reduced: bool,
    /// Seconds, for the marks' place in their motion.
    pub clock: f64,
}

impl BotComputerMarks {
    fn mark(&self, mark: MarkProps, p: &Pal) -> El {
        activity_mark::view(mark, p.text, self.reduced, self.clock)
    }
}

/// `.browser-empty`: what a panel says when it has no page or screen, in its middle.
fn empty(key: &str, glyph: Option<&'static Icon>, p: &Pal) -> El {
    let shown = col()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .grow(1.0)
        .items_center()
        .justify_center()
        .gap(9.0)
        .padding(30.0);
    shown.children(glyph.map(|glyph| icon(glyph, 26.0).color(p.text3).mb(4.0)))
}

/// Its small centred words (`.browser-empty p`: 34ch at most).
fn empty_words(words: String, ink: rune::Color, t: &Type) -> El {
    // A column as wide as it may be, for words in a plain row do not wrap.
    col().w_full().max_w(224.0).child(text(words).font(t.small).color(ink).align(Align::Center).wrap())
}

/// Renders the Computer tab (`BotComputerTab`). While the screen floats over the chat the tab says so
/// instead of streaming a second copy.
pub fn bot_computer_tab_view<S: 'static>(
    state: &BotComputerTabState,
    on_action: crate::ActionCallback<S, BotComputerTabAction>,
    marks: BotComputerMarks,
    p: &Pal,
    t: &Type,
) -> El {
    if !state.supported {
        return el();
    }
    let Some(comp) = &state.computer else {
        return el();
    };

    let mut panel = col().key("bot-computer-tab").w_full().grow(1.0).min_h(0.0);
    if state.floating {
        let cb_dock_tab = on_action.clone();
        return panel.child(
            empty("bot-computer-floating", Some(&lucide::PICTURE_IN_PICTURE_2), p)
                .child(
                    text(format!("{} is floating over the chat", state.computer_title(comp)))
                        .font(t.strong)
                        .color(p.text)
                        .align(Align::Center)
                        .wrap(),
                )
                .child(
                    Button::new("bot-computer-dock-tab", "Dock in this tab")
                        .size(Size::Small)
                        .variant(Variant::Muted)
                        .on_press(move |s: &mut S, _tx| cb_dock_tab(s, BotComputerTabAction::DockInPanel))
                        .build(p, t),
                ),
        );
    }
    if comp.state == BotComputerRunState::Running {
        let cb_float = on_action.clone();
        let works = comp.controller != BotComputerController::Person;
        panel = panel.child(
            row()
                .key("bot-computer-status-line")
                .w_full()
                .min_w(0.0)
                .min_h(40.0)
                .px(12.0)
                .py(6.0)
                .items_center()
                .gap(8.0)
                .child(computer_name_badge(comp, p, t))
                .children(works.then(|| {
                    marks.mark(
                        MarkProps {
                            size: 16.0,
                            active: comp.activity.is_some(),
                            ..MarkProps::new(ActivityMark::QuadShuffle)
                        },
                        p,
                    )
                }))
                .child(text(status_line(state, comp)).font(t.small).color(p.text2).grow(1.0).min_w(0.0).truncate())
                .child(control_button(state, comp, &on_action, false, p, t))
                .child(
                    Button::new("bot-computer-float-btn", "Float over chat")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .icon(&lucide::PICTURE_IN_PICTURE_2)
                        .icon_only()
                        .on_press(move |s: &mut S, _tx| cb_float(s, BotComputerTabAction::FloatOverChat))
                        .build(p, t),
                ),
        );
    }
    if let Some(message) = state.queue_message(comp) {
        let accent = p.status(Tone::Accent);
        panel = panel.child(
            col().w_full().px(12.0).pb(8.0).child(
                col()
                    .key("bot-computer-queue")
                    .role("status")
                    .w_full()
                    .px(12.0)
                    .py(8.0)
                    .radius(RADII.card)
                    .fill(accent.surface)
                    .child(text(message).font(t.small).color(accent.ink).wrap()),
            ),
        );
    }
    panel.child(computer_body(state, comp, &on_action, false, marks, p, t))
}

/// Where the floating screen sits: `[x, y, width, height]` in the window, its header's height, and
/// what moving it does.
pub struct BotComputerFloatPlace<S> {
    pub rect: [f32; 4],
    pub chrome: f32,
    pub place: Option<FloatingPlayerPlace<S>>,
}

/// The computer floating over its Bot's chat (`BotComputerFloat`): Dock shows it in the tab again,
/// Close only stops floating, and Escape docks except on the screen, which sends it to the computer.
pub fn bot_computer_float_view<S: 'static>(
    state: &BotComputerTabState,
    on_action: crate::ActionCallback<S, BotComputerTabAction>,
    float: BotComputerFloatPlace<S>,
    marks: BotComputerMarks,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let comp = state.computer.as_ref().filter(|_| state.supported && state.floating)?;
    let title = format!("{}'s computer", state.bot_name);
    let button = |key: &str, label: String, glyph: &'static rune::Icon, action: BotComputerTabAction| {
        let cb = on_action.clone();
        Button::new(key, label)
            .size(Size::Small)
            .variant(Variant::Transparent)
            .icon(glyph)
            .icon_only()
            .on_press(move |s: &mut S, _tx| cb(s, action.clone()))
            .build(p, t)
    };
    let mut buttons = Vec::new();
    if comp.state == BotComputerRunState::Running {
        buttons.push(control_button(state, comp, &on_action, true, p, t));
    }
    buttons.push(button(
        "bot-computer-dock",
        format!("Dock {title} in the Bot panel"),
        &lucide::PANEL_RIGHT,
        BotComputerTabAction::DockInPanel,
    ));
    buttons.push(button(
        "bot-computer-close",
        "Close floating computer".to_owned(),
        &lucide::X,
        BotComputerTabAction::CloseFloating,
    ));
    let cb_escape = on_action.clone();
    let body = computer_body(state, comp, &on_action, true, marks, p, t);
    Some(floating_player(
        FloatingPlayer {
            key: format!("bot-computer-float-{}", state.bot_id),
            prefix: "bot-computer-float",
            title: &title,
            label: title.clone(),
            role_description: "floating computer",
            rect: float.rect,
            chrome: float.chrome,
            place: float.place,
            buttons,
            body,
            on_escape: Rc::new(move |s: &mut S, _tx: &mut Tx| {
                cb_escape(s, BotComputerTabAction::DockInPanel);
            }),
        },
        p,
        t,
    ))
}

/// The screen or its state; the tab and the floating screen both show this (`BotComputerView`).
fn computer_body<S: 'static>(
    state: &BotComputerTabState,
    comp: &BotComputerStatus,
    on_action: &crate::ActionCallback<S, BotComputerTabAction>,
    in_float: bool,
    marks: BotComputerMarks,
    p: &Pal,
    t: &Type,
) -> El {
    if comp.state == BotComputerRunState::Running && !state.starting {
        return live_screen(state, comp, on_action, in_float, marks.avatar, p, t);
    }
    let body = computer_state(state, comp, on_action, &marks, p, t);
    if in_float { body.fill(p.well) } else { body }
}

/// Everything but the live screen: off, starting, waiting, stopping, unfinished (`ComputerState`).
fn computer_state<S: 'static>(
    state: &BotComputerTabState,
    comp: &BotComputerStatus,
    on_action: &crate::ActionCallback<S, BotComputerTabAction>,
    marks: &BotComputerMarks,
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
        return empty("bot-computer-banner", None, p)
            .role("status")
            .child(marks.mark(MarkProps { size: 24.0, ..MarkProps::new(ActivityMark::Bounce) }, p))
            .child(text(banner).font(t.strong).color(p.text).align(Align::Center).wrap());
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
    let mut body = empty("bot-computer-state", None, p)
        .child(name_badge)
        .child(text(title).font(t.strong).color(p.text).align(Align::Center).wrap())
        .child(empty_words(why, p.text2, t));
    if let Some(error) = &state.start_error {
        body = body.child(el().key("bot-computer-start-error").role("alert").child(empty_words(
            error.clone(),
            p.status(Tone::Red).ink,
            t,
        )));
    }
    if !stale {
        let cb = on_action.clone();
        body = body.child(
            Button::new("bot-computer-start", if state.start_error.is_some() { "Try again" } else { "Start" })
                .size(Size::Small)
                .variant(Variant::Filled)
                .icon(&lucide::PLAY)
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

/// What the Bot is doing, or that the person has the computer (`ComputerStatusLine`).
fn status_line(state: &BotComputerTabState, comp: &BotComputerStatus) -> String {
    if comp.controller == BotComputerController::Person {
        return format!("You're using {}", state.computer_title(comp));
    }
    let activity = comp.activity.as_deref().map(str::trim).filter(|activity| !activity.is_empty());
    activity.map_or_else(|| format!("{}'s computer is running", state.bot_name), str::to_owned)
}

/// Take over or Give back, whichever applies (`BotComputerControlButton`).
fn control_button<S: 'static>(
    state: &BotComputerTabState,
    comp: &BotComputerStatus,
    on_action: &crate::ActionCallback<S, BotComputerTabAction>,
    in_float: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let person_drives = comp.controller == BotComputerController::Person;
    let (key, label, glyph, action) = if person_drives {
        ("bot-computer-give-back", "Give back", &lucide::UNDO_2, BotComputerTabAction::GiveBack)
    } else {
        ("bot-computer-take-over", "Take over", &lucide::MOUSE_POINTER_CLICK, BotComputerTabAction::TakeOver)
    };
    let cb = on_action.clone();
    let mut button = Button::new(key, label).size(Size::Small).icon(glyph).disabled(state.control_busy);
    if !in_float {
        button = button.variant(if person_drives { Variant::Accent } else { Variant::Filled });
    } else {
        button = button.variant(Variant::Transparent).icon_only();
        if person_drives {
            button = button.aria_label(format!("Give back to {}", state.bot_name));
        }
    }
    button.on_press(move |s: &mut S, _tx| cb(s, action.clone())).build(p, t)
}

/// A focused screen's key as the computer gets it. Tab and Command shortcuts stay with the app, so
/// keyboard users can always leave.
fn screen_key(key: &Key, mods: Mods) -> Option<BotComputerInput> {
    if mods.cmd {
        return None;
    }
    let code = match key {
        Key::Text(typed) => format!("text:{typed}"),
        Key::Enter => "Enter".to_owned(),
        Key::Escape => "Escape".to_owned(),
        Key::Backspace => "Backspace".to_owned(),
        Key::Delete => "Delete".to_owned(),
        Key::Up => "ArrowUp".to_owned(),
        Key::Down => "ArrowDown".to_owned(),
        Key::Left => "ArrowLeft".to_owned(),
        Key::Right => "ArrowRight".to_owned(),
        _ => return None,
    };
    Some(BotComputerInput::Key { code, ctrl: mods.ctrl, alt: mods.alt, shift: mods.shift })
}

/// How the key of the element that takes the person's input starts; the computer's name follows.
pub const SCREEN_KEY_PREFIX: &str = "bot-computer-screen-";

/// The person's clicks, drags, keys and wheel on the screen, for the computer.
fn input_surface<S: 'static>(
    screen: El,
    drawn: &Rc<Cell<(f32, f32)>>,
    on_action: &crate::ActionCallback<S, BotComputerTabAction>,
) -> El {
    let (laid_out, drawn) = (Rc::clone(drawn), Rc::clone(drawn));
    let (on_drag, on_wheel, on_key) = (on_action.clone(), on_action.clone(), on_action.clone());
    screen
        // A box still growing to its new size would stretch the picture and misplace clicks.
        .instant_changes()
        .focusable(true)
        .on_layout(move |_: &mut S, rect: [f32; 4]| laid_out.set((rect[2], rect[3])))
        .on_drag(move |s: &mut S, drag: &mut Drag, _tx: &mut Tx| {
            let phase = match drag.phase {
                Phase::Down => "begin",
                Phase::Move => "move",
                Phase::Up => "end",
            };
            let (x, y) = unit_point((drag.x, drag.y), (drag.w, drag.h));
            on_drag(s, BotComputerTabAction::ScreenInput(BotComputerInput::Pointer { phase, x, y }));
        })
        .on_key(move |s: &mut S, ev, _tx| {
            let Some(input) = screen_key(&ev.key, ev.mods) else { return false };
            on_key(s, BotComputerTabAction::ScreenInput(input));
            true
        })
        .on_wheel(move |s: &mut S, wheel: WheelEvent, _tx| {
            if wheel.dx != 0.0 || wheel.dy != 0.0 {
                let (x, y) = unit_point((wheel.x, wheel.y), drawn.get());
                // The DOM counts a wheel by how far the page scrolls, the other way from the content.
                let (dx, dy) = (-f64::from(wheel.dx), -f64::from(wheel.dy));
                on_wheel(s, BotComputerTabAction::ScreenInput(BotComputerInput::Wheel { x, y, dx, dy }));
            }
            true
        })
}

/// Where a point of the screen's element is across the picture, 0 to 1.
fn unit_point((x, y): (f32, f32), (w, h): (f32, f32)) -> (f64, f64) {
    let across = |at: f32, of: f32| f64::from((at / of.max(1.0)).clamp(0.0, 1.0));
    (across(x, w), across(y, h))
}

/// The live screen of a running computer: picture, avatar, read-only hint and the person's input
/// (`ComputerScreen`).
fn live_screen<S: 'static>(
    state: &BotComputerTabState,
    comp: &BotComputerStatus,
    on_action: &crate::ActionCallback<S, BotComputerTabAction>,
    in_float: bool,
    avatar: El,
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
    let (width, height) = state.screen_size();
    let screen = el()
        .key(format!("{SCREEN_KEY_PREFIX}{}", comp.vm_name))
        .role("application")
        .role_description("computer screen")
        .label(screen_label)
        .aspect_fit(width as f32 / height.max(1) as f32)
        .fill(p.well)
        .clip_rounded(if in_float { 0.0 } else { RADII.card });
    let mut screen = input_surface(screen, &state.screen_box, on_action);
    if let Some(picture) = &state.picture {
        screen = screen.child(el().key("bot-computer-frame").w_full().h_full().pixels(picture.image.pixels()));
    }

    // The avatar and the hint show while connecting too; a lost stream covers them with Reconnect.
    let overlays = state.stream_error.is_none();
    if let Some((left, top)) = state.pointer_at().filter(|_| overlays) {
        // Spacers put a point of no size where the Bot acted, whatever size the screen is drawn at.
        let point = el().key("bot-computer-pointer").w(0.0).h(0.0).child(avatar.absolute(2.0, 2.0));
        screen = screen.child(
            col()
                .a11y_hidden()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .child(el().grow(top))
                .child(row().w_full().child(el().grow(left)).child(point).child(el().grow(1.0 - left)))
                .child(el().grow(1.0 - top)),
        );
    }
    if !person_drives && overlays {
        screen =
            screen.child(row().pin(Some(0.0), None, Some(0.0), Some(10.0)).justify_center().child(
                el().key("bot-computer-read-only").px(10.0).py(4.0).radius(RADII.menu).fill(p.popover).child(
                    text(format!("{driver} is using it · Click or type to take over")).font(t.small).color(p.text2),
                ),
            ));
    }
    if !overlays {
        let cb = on_action.clone();
        screen = screen.child(
            col()
                .key("bot-computer-stream-error")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .fill(p.popover)
                .items_center()
                .justify_center()
                .gap(10.0)
                .child(text(format!("{owner}'s screen stopped updating.")).font(t.small).color(p.text2))
                .child(
                    Button::new("bot-computer-reconnect", "Reconnect")
                        .size(Size::Small)
                        .variant(Variant::Muted)
                        .icon(&lucide::REFRESH_CW)
                        .on_press(move |s: &mut S, _tx| cb(s, BotComputerTabAction::ReconnectScreen))
                        .build(p, t),
                ),
        );
    }

    let status = if !overlays {
        "Disconnected".to_owned()
    } else if state.picture.is_none() {
        "Connecting…".to_owned()
    } else if person_drives {
        format!("You're using {owner}")
    } else {
        format!("{driver} is using {owner}")
    };
    let stage =
        col().key("bot-computer-stage").w_full().grow(1.0).min_h(0.0).items_center().justify_center().fill(p.well);
    let stage = if in_float { stage } else { stage.padding(12.0) };
    stage.child(screen).child(
        // For assistive technology only.
        el().key("bot-computer-stream-status")
            .role("status")
            .label(status.clone())
            .absolute(0.0, 0.0)
            .w(1.0)
            .h(1.0)
            .clip_rounded(0.0)
            .child(text(status)),
    )
}

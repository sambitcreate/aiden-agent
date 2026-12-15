//! Bot Computer tab & floating viewer (`renderer/main/bots/bot-computer-tab.tsx`),
//! wired directly to `aiden_bot_computers::shared` viewer/state types.

use std::collections::HashSet;

use aiden_bot_computers::shared::{
    BotComputerController, BotComputerPointer, BotComputerRunState, BotComputerStatus, BotComputerViewerRequest,
};
use aiden_ui::components::button::{Button, Size, Variant};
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
            stream_error: None,
            live_screen: false,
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
        self.start_error = None;
        if self.computer.as_ref().is_some_and(|c| c.state == BotComputerRunState::Stopped) {
            self.starting = true;
            self.viewer_grants_requested.push(BotComputerViewerRequest { start: true });
        }
        self.sync_live_screen();
    }

    pub fn fail_start(&mut self, error: impl Into<String>) {
        self.starting = false;
        self.start_error = Some(error.into());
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
    Button::new("bot-computer-card", format!("{}'s computer · {subtitle}", state.bot_name))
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

    if let Some(err) = &state.start_error {
        let cb_retry = on_action.clone();
        panel = panel.child(
            col()
                .key("bot-computer-start-error")
                .role("alert")
                .gap(6.0)
                .child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink))
                .child(
                    Button::new("bot-computer-try-again", "Try again")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb_retry(s, BotComputerTabAction::StartComputer))
                        .build(p, t),
                ),
        );
    } else if state.starting || comp.state == BotComputerRunState::Starting {
        panel = panel.child(
            el().key("bot-computer-banner")
                .role("status")
                .child(text(format!("Starting {}'s computer…", state.bot_name)).font(t.small).color(p.text2)),
        );
    } else if comp.state == BotComputerRunState::Stopped {
        let cb_start = on_action.clone();
        panel = panel.child(text(format!("{}'s computer is off", state.bot_name)).font(t.strong).color(p.text)).child(
            Button::new("bot-computer-start", "Start")
                .size(Size::Small)
                .variant(Variant::Accent)
                .on_press(move |s: &mut S, _tx| cb_start(s, BotComputerTabAction::StartComputer))
                .build(p, t),
        );
    } else if comp.state == BotComputerRunState::Running {
        if state.floating {
            panel = panel.child(
                text(format!("{}'s computer is floating over the chat", state.bot_name)).font(t.small).color(p.text2),
            );
        } else {
            panel = panel.child(render_live_screen(state, comp, &on_action, false, p, t));
        }
    }

    if state.floating && comp.state == BotComputerRunState::Running {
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
            .child(render_live_screen(state, comp, &on_action, true, p, t));
        return col().gap(12.0).child(panel).child(float_frame);
    }

    panel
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
    let owner = format!("{}'s computer", state.bot_name);
    let screen_label = if person_drives {
        format!("{owner} screen. Click or drag to use the mouse; type to send keys while focused.")
    } else {
        format!("{owner} screen. {} is using it; click or type here to take over.", state.bot_name)
    };
    let status_line = if person_drives {
        format!("You're using {}", owner)
    } else {
        comp.activity
            .as_deref()
            .map(str::trim)
            .filter(|activity| !activity.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{owner} is running"))
    };

    let mut controls = row().gap(8.0);
    if person_drives {
        let cb = on_action.clone();
        controls = controls.child(
            Button::new("bot-computer-give-back", "Give back")
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| cb(s, BotComputerTabAction::GiveBack))
                .build(p, t),
        );
    } else {
        let cb = on_action.clone();
        controls = controls.child(
            Button::new("bot-computer-take-over", "Take over")
                .size(Size::Small)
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
        if person_drives { format!("You're using {owner}") } else { format!("{} is using {owner}", state.bot_name) }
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
        .child(text(status_line.clone()).font(t.small).color(p.text2))
        .child(
            el().key("bot-computer-stream-status")
                .role("status")
                .child(text(stream_status).font(t.small).color(p.text3)),
        );

    if !person_drives {
        screen = screen.child(el().key("bot-computer-read-only").child(
            text(format!("{} is using it · Click or type to take over", state.bot_name)).font(t.small).color(p.text2),
        ));
    }

    if let Some(act) = &comp.activity
        && !person_drives
        && !act.trim().is_empty()
    {
        screen = screen.child(
            el().key("bot-computer-activity").role("status").child(text(act.clone()).font(t.small).color(p.text3)),
        );
    }

    if let Some((left, top)) = state.pointer_percent() {
        screen = screen
            .child(el().key("bot-computer-pointer").role("img").label(format!("{} at {left}, {top}", state.bot_name)));
    }

    if let Some(message) = &state.stream_error {
        let cb_reconnect = on_action.clone();
        let mut overlay = col()
            .key("bot-computer-stream-error")
            .gap(6.0)
            .child(text(format!("{owner}'s screen stopped updating.")).font(t.small).color(p.text2));
        if message.trim().is_empty() {
            overlay = overlay.child(el().key("bot-computer-stream-error-empty"));
        }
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

//! The Computer tab's live screen (`bot-computer-tab.tsx`) and the same screen floating over the
//! Bot's chat (`bot-computer-float.tsx`): what is watched, what the person does on it, and where it
//! floats. Watching asks for a `start: false` grant and never starts a computer.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use aiden_bot_computers::shared::{BOT_COMPUTER_VIEWER_HOST_ID, BotComputerController, BotComputerRunState};
use aiden_devices::client::{
    DEVICE_MINI_PLAYER_CHROME_HEIGHT, MiniPlayerGeometry, MiniPlayerSize, device_mini_player_frame,
    device_mini_player_geometry, keyboard_device_mini_player, parse_device_mini_player_geometry,
    serialize_device_mini_player_geometry,
};
use aiden_devices::shared::DeviceStreamGrant;
use aiden_feature_bots::bot_avatar::{BotAvatarProps, BotAvatarSize, bot_avatar};
use aiden_feature_bots_pages::browser_tab::BotPanelTab;
use aiden_feature_bots_pages::computer_tab::{
    BotComputerFloatPlace, BotComputerInput, BotComputerPicture, BotComputerTabAction, BotComputerTabState,
    bot_computer_float_view, bot_computer_tab_view,
};
use aiden_feature_devices::host::MiniPlayerDrag;
use aiden_feature_devices::{MiniPlayerFit, drag_floating_player};
use aiden_ui::components::floating_player::FloatingPlayerPlace;
use aiden_ui::{Pal, Type};
use rune::{Drag, El, Tx, el};

use super::ui::{BotsUiState, bot_panel_layout, open_bot_panel};
use crate::app::App;
use crate::devices::computer_screen::ComputerKey;

/// How often the Bot's pointer is read while it drives a screen someone watches (`useBotPointer`).
const POINTER_POLL_MS: i64 = 500;

/// Where the floating computer was left (`BOT_COMPUTER_FLOAT_STORAGE_KEY`).
const FLOAT_KEY: &str = "aiden-agent.bots.computer-float-v1";

/// What the window keeps for the screen besides the tab's own state.
#[derive(Default)]
pub struct ComputerScreenUi {
    /// Where the floating screen was left; read from the saved preferences when it first floats.
    geometry: Option<MiniPlayerGeometry>,
    drag: Option<MiniPlayerDrag>,
    /// When the Bot's pointer is read next.
    pointer_due: Option<i64>,
}

fn action(app: &mut App, action: BotComputerTabAction) {
    handle(app, action);
}

/// The tab follows the Bot whose chat opened. Nothing of the last one's computer stays: neither its
/// picture nor the floating screen.
pub(super) fn follow_bot(ui: &mut BotsUiState, bot_id: &str) {
    if ui.computer_tab.bot_id == bot_id {
        return;
    }
    let last = &ui.computer_tab;
    let mut tab = BotComputerTabState::new(bot_id, "", last.supported, false, BotPanelTab::Activity);
    tab.document_visible = last.document_visible;
    tab.bot_names.clone_from(&last.bot_names);
    let computers = ui.computer_section.status.iter().flat_map(|status| &status.computers);
    tab.on_computer_status(computers.into_iter().find(|computer| computer.bot_id == bot_id).cloned());
    ui.computer_tab = tab;
}

/// The Computer tab of the open Bot.
pub(super) fn tab_view(s: &App, p: &Pal, t: &Type) -> El {
    bot_computer_tab_view::<App>(&s.bots_ui.computer_tab, Rc::new(action), pointer_avatar(s, p), p, t)
}

/// The Bot's face where it last acted.
fn pointer_avatar(s: &App, p: &Pal) -> El {
    let bot_id = &s.bots_ui.computer_tab.bot_id;
    let Some(bot) = s.bots_ui.sidebar.bots_data.iter().flatten().find(|bot| &bot.id == bot_id) else { return el() };
    let props =
        BotAvatarProps::new(bot.avatar.clone(), bot.name.clone()).bot_id(bot.id.clone()).size(BotAvatarSize::Small);
    bot_avatar(&props, p)
}

/// Starts what the tab asked for. A screen that only wants watching is opened by [`poll`].
pub(super) fn drain_starts(app: &mut App) {
    let requests = &app.bots_ui.computer_tab.viewer_grants_requested;
    let seen = app.bots_ui.computer_tab_grants_seen.min(requests.len());
    let start = requests[seen..].iter().any(|request| request.start);
    app.bots_ui.computer_tab_grants_seen = requests.len();
    if start && let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
        app.services.bots.start_computer_async(&bot_id);
    }
}

pub(super) fn handle(app: &mut App, action: BotComputerTabAction) {
    let bot_id = app.bots_ui.active_bot_id.clone();
    match action {
        BotComputerTabAction::OpenComputerCard => {
            open_bot_panel(app, "computer");
            app.bots_ui.computer_tab.open_from_activity();
        }
        BotComputerTabAction::BackToActivity => {
            app.bots_ui.computer_tab.back_to_activity();
            app.bots_ui.panel_tab = "settings".to_owned();
        }
        BotComputerTabAction::StartComputer => app.bots_ui.computer_tab.start(),
        BotComputerTabAction::TakeOver | BotComputerTabAction::GiveBack => {
            app.bots_ui.computer_tab.control_busy = true;
            if let Some(bot_id) = bot_id {
                app.services.bots.computer_control_async(&bot_id, action == BotComputerTabAction::TakeOver);
            }
        }
        BotComputerTabAction::FloatOverChat => {
            if app.bots_ui.computer_screen.geometry.is_none() {
                let saved = crate::ui_state::load(app);
                let left = parse_device_mini_player_geometry(saved.get(FLOAT_KEY).and_then(aiden_json::Value::as_str));
                app.bots_ui.computer_screen.geometry = Some(left);
            }
            app.bots_ui.computer_tab.float_over_chat();
        }
        BotComputerTabAction::DockInPanel => {
            app.bots_ui.computer_tab.dock_in_panel();
            open_bot_panel(app, "computer");
        }
        BotComputerTabAction::CloseFloating => app.bots_ui.computer_tab.close_floating(),
        BotComputerTabAction::ScreenInput(input) => screen_input(app, &input),
        BotComputerTabAction::ReconnectScreen => app.bots_ui.computer_tab.reconnect_stream(),
    }
    drain_starts(app);
    app.sync();
}

/// The person used the screen. While they drive it goes to the computer. While the Bot drives, the
/// first press, key or wheel takes over and goes no further: the viewer (`viewer_hub.rs`) holds back
/// what took over, so it is sent there too, except a key, which only says that one was pressed.
fn screen_input(app: &mut App, input: &BotComputerInput) {
    let bot_drives = app.bots_ui.computer_tab.computer.as_ref().is_some_and(|computer| {
        computer.state == BotComputerRunState::Running && computer.controller == BotComputerController::Bot
    });
    let mut reached = false;
    if let Some(screen) = app.devices.computer_screen() {
        reached = screen.input_connected();
        match input {
            BotComputerInput::Pointer { phase, x, y } => screen.pointer(phase, *x, *y),
            BotComputerInput::Wheel { x, y, dx, dy } => screen.wheel((*x, *y), (*dx, *dy)),
            BotComputerInput::Key { .. } if bot_drives => {
                screen.key(ComputerKey { code: "ShiftLeft", ctrl: false, alt: false, shift: false });
            }
            BotComputerInput::Key { code, ctrl, alt, shift } => {
                screen.key(ComputerKey { code, ctrl: *ctrl, alt: *alt, shift: *shift });
            }
        }
    }
    // Moving over the screen is not using it.
    let used = !matches!(input, BotComputerInput::Pointer { phase, .. } if *phase != "begin");
    if !bot_drives || !used {
        return;
    }
    app.bots_ui.computer_tab.on_screen_input();
    if !reached && let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
        app.services.bots.computer_control_async(&bot_id, true);
    }
}

/// Whether the open page is the chat the Computer tab belongs to.
fn on_page(app: &App) -> bool {
    super::chat_sync::open_chat(app).is_some_and(|open| open == app.bots_ui.computer_tab.bot_id)
}

/// A hand-off on the Bot's computer that the person now holds shows the computer, once per card and
/// without moving focus: Finish on your Mac on a phone (`BotComputerSignInReveal`). A remembered view
/// of the chat is not enough, and a computer that already floats over the chat stays there.
fn reveal_handoff(app: &mut App) -> bool {
    let pane = &app.bots_ui.chat_pane;
    let tab = &app.bots_ui.computer_tab;
    let live = !pane.live_stale && pane.snapshot().is_some_and(|shown| app.bots_ui.live_epochs.contains(&shown.epoch));
    if !live || tab.floating {
        return false;
    }
    let handoff = pane.handoff().filter(|handoff| handoff.target.as_deref() == Some("computer"));
    let Some(wait_id) = handoff.map(|handoff| handoff.wait_id.clone()) else { return false };
    if !app.bots_ui.computer_tab.on_phone_handoff_takeover(&wait_id, live) {
        return false;
    }
    open_bot_panel(app, "computer");
    true
}

/// Keeps the watched screen level with the page: opens it while the tab or the floating screen shows
/// a running computer, closes it otherwise, and takes in its frames and the Bot's pointer.
pub(super) fn poll(app: &mut App, tx: &mut Tx) -> bool {
    let shown = on_page(app);
    let mut changed = shown && reveal_handoff(app);
    let on_tab = shown && app.bots_ui.panel_open && app.bots_ui.panel_tab == "computer";
    let tab = &mut app.bots_ui.computer_tab;
    if !shown && tab.floating {
        tab.close_floating();
        changed = true;
    }
    tab.on_panel(on_tab);
    drain_starts(app);

    let tab = &app.bots_ui.computer_tab;
    let wanted = (shown && tab.screen_active() && tab.stream_error.is_none())
        .then(|| tab.computer.as_ref().map(|computer| (tab.bot_id.clone(), computer.vm_name.clone())))
        .flatten();
    let Some((bot_id, vm_name)) = wanted else {
        app.bots_ui.computer_screen.pointer_due = None;
        return app.devices.close_computer_screen() | changed;
    };
    if !app.devices.computer_screen().is_some_and(|screen| screen.shows(&bot_id, &vm_name)) {
        let (computers, id) = (Arc::clone(&app.services.bot_computers), bot_id.clone());
        let grants = Box::new(move || {
            let lent = computers.viewer_grant(&id, false)?.grant;
            let expires_at = i64::try_from(lent.expires_at).unwrap_or(i64::MAX);
            Ok(DeviceStreamGrant { origin: lent.origin, token: lent.token, expires_at })
        });
        app.devices.open_computer_screen(BOT_COMPUTER_VIEWER_HOST_ID, &bot_id, &vm_name, grants);
        app.bots_ui.computer_tab.picture = None;
        app.bots_ui.computer_screen.pointer_due = None;
        changed = true;
    }
    if let Some(screen) = app.devices.computer_screen() {
        let change = screen.poll();
        let tab = &mut app.bots_ui.computer_tab;
        if change.picture {
            tab.picture = screen.picture().map(|(image, size)| BotComputerPicture { image, size });
            changed = true;
        }
        if change.failed {
            tab.picture = None;
            tab.on_stream_error("The computer's screen stopped updating.");
            app.devices.close_computer_screen();
            return true;
        }
    }
    changed | poll_pointer(app, &bot_id, tx)
}

fn poll_pointer(app: &mut App, bot_id: &str, tx: &mut Tx) -> bool {
    let tab = &app.bots_ui.computer_tab;
    if tab.computer.as_ref().is_none_or(|computer| computer.controller != BotComputerController::Bot) {
        app.bots_ui.computer_screen.pointer_due = None;
        return false;
    }
    let now = app.now();
    let due = app.bots_ui.computer_screen.pointer_due.filter(|due| *due > now);
    let mut changed = false;
    if due.is_none() {
        let pointer = app.services.bot_computers.last_pointer(bot_id);
        changed = app.bots_ui.computer_tab.pointer != pointer;
        app.bots_ui.computer_tab.pointer = pointer;
    }
    let due = due.unwrap_or(now + POINTER_POLL_MS);
    app.bots_ui.computer_screen.pointer_due = Some(due);
    tx.wake_after(Duration::from_millis(u64::try_from(due - now).unwrap_or_default().max(16)));
    changed
}

/// The computer floating over its Bot's chat, below the header and beside an inline panel.
pub(crate) fn float_overlay(s: &App) -> Option<El> {
    let tab = &s.bots_ui.computer_tab;
    if !tab.floating || !on_page(s) {
        return None;
    }
    let (window_w, window_h) = s.viewport();
    let layout = bot_panel_layout(s);
    let beside = if s.bots_ui.panel_open && layout.inline { layout.width } else { 0.0 };
    let page_w = if s.shell.split.state().compact() { window_w } else { s.environment_container_width() };
    let top = aiden_shell::look::HEADER_BAND;
    let container =
        MiniPlayerSize { width: f64::from((page_w - beside).max(0.0)), height: f64::from((window_h - top).max(0.0)) };
    let (width, height) = tab.screen_size();
    let source = MiniPlayerSize { width: f64::from(width), height: f64::from(height) };
    let fit = MiniPlayerFit { source, container };
    let screen = &s.bots_ui.computer_screen;
    let frame = screen.drag.map_or_else(|| device_mini_player_frame(source, container, geometry(s)), |drag| drag.live);
    let place = FloatingPlayerPlace {
        on_drag: Rc::new(move |app: &mut App, edge: Option<&'static str>, drag: &Drag, _: &mut Tx| {
            let kept = drag_floating_player(&mut app.bots_ui.computer_screen.drag, drag, edge, frame, fit);
            if let Some(kept) = kept {
                keep_geometry(app, kept);
            }
            app.sync();
        }),
        on_key: Rc::new(move |app: &mut App, key: &str, shift: bool, _: &mut Tx| {
            let Some(next) = keyboard_device_mini_player(key, shift, frame, fit.source, fit.container) else {
                return false;
            };
            keep_geometry(app, device_mini_player_geometry(next));
            app.sync();
            true
        }),
    };
    let x = window_w - page_w + frame.x as f32;
    let float = BotComputerFloatPlace {
        rect: [x, top + frame.y as f32, frame.width as f32, frame.height as f32],
        chrome: DEVICE_MINI_PLAYER_CHROME_HEIGHT as f32,
        place: Some(place),
    };
    let (p, t, _) = crate::hosts::kit(s);
    bot_computer_float_view::<App>(tab, Rc::new(action), float, pointer_avatar(s, &p), &p, &t)
}

fn geometry(s: &App) -> MiniPlayerGeometry {
    s.bots_ui.computer_screen.geometry.unwrap_or_default()
}

fn keep_geometry(app: &mut App, kept: MiniPlayerGeometry) {
    if geometry(app) != kept {
        crate::ui_state::persist(app, FLOAT_KEY, &serialize_device_mini_player_geometry(kept));
    }
    app.bots_ui.computer_screen.geometry = Some(kept);
}

/// The window was hidden or shown: a hidden screen stops and gives up its grant.
pub fn on_visibility(app: &mut App, visible: bool) {
    app.bots_ui.computer_tab.on_document_visible(visible);
    if !visible {
        app.devices.close_computer_screen();
    }
}

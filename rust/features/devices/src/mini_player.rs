//! Floating device mini-player (`renderer/components/device-mini-player.tsx`).
//!
//! The player floats over this chat's area only while this chat's session is open. Closing it
//! only hides it (the simulator session stays open); Dock and Escape put it back in its tab.
//! Drag the header to move it (it snaps to nearby edges and corners), drag any edge to resize it,
//! or focus the header and use the arrow keys and plus or minus.

use std::rc::Rc;

use aiden_devices::client::{
    MiniPlayerEdge, MiniPlayerFrame, MiniPlayerGeometry, MiniPlayerSize, device_mini_player_frame,
    device_mini_player_geometry, device_tab_key, fitted_screen_size, keyboard_device_mini_player,
    move_device_mini_player, resize_device_mini_player, snap_device_mini_player,
};
use aiden_devices::shared::devices::{DeviceKind, DevicePlatform, DeviceSummary};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::floating_player::{FloatingPlayer, FloatingPlayerPlace, floating_player};
use rune::{Drag, El, Icon, Phase, Tx, col, el, text};

use crate::controls::sr_only;
use crate::features::device_keys_ready;
use crate::host::{DevicesCommand, DevicesHost, MiniPlayerDrag, ViewerStreamStatus};
use crate::panel::stopped_overlay;
use crate::screen::{touch_dots, touch_surface};

pub const DEVICE_MINI_PLAYER_KEY: &str = "device-mini-player";
/// The header above the screen.
pub const DEVICE_MINI_PLAYER_CHROME_HEIGHT: f32 = aiden_devices::client::DEVICE_MINI_PLAYER_CHROME_HEIGHT as f32;
/// `DRAG_SLOP_PX`: how far a press moves before it is a drag.
const DRAG_SLOP: f32 = 4.0;

/// Where the player sits, in window coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceMiniPlayerRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The placeholder screen shape before a first frame.
pub fn device_mini_player_source(kind: DeviceKind) -> (f64, f64) {
    let size = aiden_devices::client::device_mini_player_source(kind, None);
    (size.width, size.height)
}

/// The device floating over the active chat, if any.
pub fn floating_device_kind<H: DevicesHost>(host: &H) -> Option<DeviceKind> {
    let (_, _, device) = floating_target(host)?;
    Some(device.map_or(DeviceKind::Other, |d| d.kind))
}

type FloatingTarget<'a> = (&'a str, &'a str, Option<&'a DeviceSummary>);

/// `DeviceMiniPlayerHost`: the player follows its chat's device session and goes away with it.
fn floating_target<H: DevicesHost>(host: &H) -> Option<FloatingTarget<'_>> {
    let state = host.device_state()?;
    let ui = host.devices_ui();
    let chat_id = ui.active_chat_id.as_deref()?;
    let (host_id, device_id) = ui.floating_session.as_ref()?;
    state.sessions.iter().find(|s| s.chat_id == chat_id && &s.host_id == host_id && &s.device_id == device_id).map(
        |_| {
            let device = state.devices.iter().find(|d| &d.host_id == host_id && &d.id == device_id);
            (host_id.as_str(), device_id.as_str(), device)
        },
    )
}

/// What the player is fitted into: the displayed screen's shape and the chat's area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MiniPlayerFit {
    pub source: MiniPlayerSize,
    pub container: MiniPlayerSize,
}

/// One pointer step of a move, or of a resize from the named edge, on a player shown at `shown`.
/// `current` keeps the drag between steps. Returns where the player stays once it is let go.
pub fn drag_floating_player(
    current: &mut Option<MiniPlayerDrag>,
    drag: &Drag,
    edge: Option<&str>,
    shown: MiniPlayerFrame,
    fit: MiniPlayerFit,
) -> Option<MiniPlayerGeometry> {
    if drag.phase == Phase::Down {
        *current = Some(MiniPlayerDrag { start: shown, live: shown, moved: false });
        return None;
    }
    let edge = edge.and_then(|name| MiniPlayerEdge::ALL.into_iter().find(|edge| edge.short() == name));
    let step = current.as_mut()?;
    if step.moved || drag.dx.hypot(drag.dy) >= DRAG_SLOP {
        let delta = (f64::from(drag.dx), f64::from(drag.dy));
        step.moved = true;
        step.live = match edge {
            Some(edge) => resize_device_mini_player(step.start, edge, delta, fit.source, fit.container),
            None => move_device_mini_player(step.start, delta, fit.source, fit.container),
        };
    }
    if drag.phase != Phase::Up {
        return None;
    }
    let done = current.take().filter(|done| done.moved)?;
    let placed = if edge.is_some() { done.live } else { snap_device_mini_player(done.live, fit.container) };
    Some(device_mini_player_geometry(placed))
}

/// Renders the floating player when a session is floating over this chat. It sits where the user
/// put it inside `DevicesUiState::mini_player_area`; a host that has not set the area places it at
/// `rect`, and then it stays there.
pub fn device_mini_player<H: DevicesHost>(host: &H, rect: DeviceMiniPlayerRect) -> Option<El> {
    let (hid, did, device) = floating_target(host)?;
    let ui = host.devices_ui();
    let key = device_tab_key(hid, did);
    let saved = ui.active_chat_id.as_deref().and_then(|chat| ui.workspace.tabs(chat).title(&key).map(str::to_owned));
    let name = saved.unwrap_or_else(|| device.map_or_else(|| did.to_owned(), |d| d.name.clone()));
    let platform = device.map_or(DevicePlatform::Ios, |d| d.platform);
    let kind = device.map_or(DeviceKind::Other, |d| d.kind);
    // The frame belongs to the selected session, which the Devices tab can change under the player.
    let live = ui.selected_session == ui.floating_session;
    let shown = ui.frame_size.filter(|_| live).map(|(width, height)| (f64::from(width), f64::from(height)));
    let source = aiden_devices::client::device_mini_player_source(kind, shown);
    let area = ui.mini_player_area;
    let placed = area.map(|[_, _, width, height]| {
        let fit = MiniPlayerFit { source, container: MiniPlayerSize { width, height } };
        let stored = device_mini_player_frame(source, fit.container, ui.workspace.geometry());
        (ui.mini_player_drag.map_or(stored, |drag| drag.live), fit)
    });
    let rect = match (area, &placed) {
        (Some([x, y, _, _]), Some((frame, _))) => DeviceMiniPlayerRect {
            x: (x + frame.x) as f32,
            y: (y + frame.y) as f32,
            width: frame.width as f32,
            height: frame.height as f32,
        },
        _ => rect,
    };

    let target = (hid.to_owned(), did.to_owned());
    let (p, t, reduced) = host.devices_kit();
    let stream_live = ui.stream_status == ViewerStreamStatus::Live;
    let dock = DevicesCommand::DockSession { host_id: target.0.clone(), device_id: target.1.clone() };
    let hide = DevicesCommand::HideFloating { host_id: target.0.clone(), device_id: target.1.clone() };
    let button = |key: &str, label: &str, glyph: &'static Icon, disabled: bool, command: DevicesCommand| {
        Button::<H>::new(key, label)
            .aria_label(label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(glyph)
            .icon_only()
            .disabled(disabled)
            .reduced(reduced)
            .on_press(move |h, tx: &mut Tx| h.on_device_command(command.clone(), tx))
            .build(&p, &t)
    };
    let mut buttons = Vec::new();
    let actions: &[(&str, &str, &'static Icon, &str)] = if platform == DevicePlatform::Android {
        &[
            ("mini-back", "Back", &lucide::ARROW_LEFT, "back"),
            ("mini-home", "Home", &lucide::HOUSE, "home"),
            ("mini-recents", "Recents", &lucide::SQUARE, "recents"),
        ]
    } else {
        &[("mini-home", "Home", &lucide::HOUSE, "home"), ("mini-rotate", "Rotate", &lucide::ROTATE_CW, "rotate")]
    };
    for (key, label, glyph, action) in actions.iter().copied() {
        let command = DevicesCommand::ViewerAction {
            host_id: target.0.clone(),
            device_id: target.1.clone(),
            action: action.to_owned(),
        };
        buttons.push(button(key, label, glyph, !device_keys_ready(platform, stream_live), command));
    }
    let escape = dock.clone();
    buttons.push(button("mini-dock", "Dock device in its tab", &lucide::PANEL_RIGHT, false, dock));
    buttons.push(button("mini-close", "Close floating device", &lucide::X, false, hide));

    let status = match ui.stream_status {
        ViewerStreamStatus::Live => "Live",
        ViewerStreamStatus::Offline => "Disconnected",
        ViewerStreamStatus::Connecting | ViewerStreamStatus::Reconnecting => "Connecting…",
    };
    let space = (f64::from(rect.width), f64::from(rect.height - DEVICE_MINI_PLAYER_CHROME_HEIGHT));
    let (width, height) = fitted_screen_size(source.width / source.height, space);
    let size = (width.max(1.0) as f32, height.max(1.0) as f32);
    let place = placed.map(|(frame, fit)| FloatingPlayerPlace {
        on_drag: Rc::new(move |h: &mut H, edge: Option<&str>, drag: &Drag, tx: &mut Tx| {
            let kept = drag_floating_player(&mut h.devices_ui_mut().mini_player_drag, drag, edge, frame, fit);
            if let Some(geometry) = kept {
                h.on_mini_player_layout_change(geometry, tx);
            }
        }),
        on_key: Rc::new(move |h: &mut H, key: &str, shift: bool, tx: &mut Tx| {
            let next = keyboard_device_mini_player(key, shift, frame, fit.source, fit.container);
            let moved = next.map(|next| h.on_mini_player_layout_change(device_mini_player_geometry(next), tx));
            moved.is_some()
        }),
    });
    let body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .justify_center()
        .child(mini_screen(host, &name, &target, size, live))
        .child(sr_only(text(status)).key("mini-status").role("status").label(status));
    Some(floating_player(
        FloatingPlayer {
            key: DEVICE_MINI_PLAYER_KEY.to_owned(),
            prefix: "mini",
            title: &name,
            label: format!("{name}, floating device. Escape to put it back in its tab."),
            role_description: "floating device",
            rect: [rect.x, rect.y, rect.width, rect.height],
            chrome: DEVICE_MINI_PLAYER_CHROME_HEIGHT,
            place,
            buttons,
            body,
            // The screen sends its keys to the device; everywhere else Escape docks.
            on_escape: Rc::new(move |h: &mut H, tx: &mut Tx| h.on_device_command(escape.clone(), tx)),
        },
        &p,
        &t,
    ))
}

/// The floating screen: its element is exactly the picture, so a touch lands where it is made.
/// While it has focus its keys, Escape included, go to the device.
fn mini_screen<H: DevicesHost>(host: &H, name: &str, target: &(String, String), size: (f32, f32), live: bool) -> El {
    let ui = host.devices_ui();
    let (p, t, reduced) = host.devices_kit();
    let screen = col()
        .key("mini-screen")
        // ARIA's `application`: Rune has no such role, and drops the description of a role it does not know.
        .role("group")
        .label(format!("{name} screen. Click or drag to touch; type to send keys while focused."))
        .role_description("simulator screen")
        .w(size.0)
        .h(size.1)
        .items_center()
        .justify_center()
        .fill(p.well);
    let mut screen = touch_surface::<H>(screen, target, size, false);
    if let Some(frame) = ui.frame.as_ref().filter(|_| live) {
        let label = format!("{name} screen");
        screen = screen.child(el().key("mini-frame").role("img").label(label).w_full().h_full().pixels(frame.pixels()));
    }
    for dot in touch_dots(ui, size, &p) {
        screen = screen.child(dot);
    }
    if ui.stream_status == ViewerStreamStatus::Offline {
        let stopped = "The simulator stream stopped.".to_owned();
        screen = screen.child(stopped_overlay::<H>("mini-stream-reconnect", stopped, reduced, &p, &t));
    }
    screen
}

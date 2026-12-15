//! Floating device mini-player (`renderer/components/device-mini-player.tsx`).
//!
//! The player floats over this chat's area only while this chat's session is open. Closing it
//! only hides it (the simulator session stays open); Dock and Escape put it back in its tab.
//! Drag the header to move it (it snaps to nearby edges and corners), drag any edge to resize it,
//! or focus the header and use the arrow keys and plus or minus.

use aiden_devices::client::{
    MiniPlayerEdge, MiniPlayerFrame, MiniPlayerSize, device_mini_player_frame, device_mini_player_geometry,
    device_tab_key, fitted_screen_size, keyboard_device_mini_player, move_device_mini_player,
    resize_device_mini_player, snap_device_mini_player,
};
use aiden_devices::shared::devices::{DeviceKind, DevicePlatform, DeviceSummary};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::Pal;
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{Drag, El, Icon, Key, Phase, Tx, col, el, icon, row, text};

use crate::controls::sr_only;
use crate::features::device_keys_ready;
use crate::host::{DevicesCommand, DevicesHost, MiniPlayerDrag, ViewerStreamStatus};
use crate::screen::{touch_dots, touch_surface};

pub const DEVICE_MINI_PLAYER_KEY: &str = "device-mini-player";
/// The header above the screen.
pub const DEVICE_MINI_PLAYER_CHROME_HEIGHT: f32 = aiden_devices::client::DEVICE_MINI_PLAYER_CHROME_HEIGHT as f32;
/// `z-(--z-overlay)`: above the floating browser, under the app's menus and dialogs.
const DEVICE_MINI_PLAYER_PAINT_ORDER: i16 = 49;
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
#[derive(Clone, Copy)]
struct Fit {
    source: MiniPlayerSize,
    container: MiniPlayerSize,
}

/// One pointer step of a move, or of a resize from `edge`.
fn on_frame_drag<H: DevicesHost>(
    host: &mut H,
    drag: &Drag,
    edge: Option<MiniPlayerEdge>,
    (shown, fit): (MiniPlayerFrame, Fit),
    tx: &mut Tx,
) {
    if drag.phase == Phase::Down {
        host.devices_ui_mut().mini_player_drag = Some(MiniPlayerDrag { start: shown, live: shown, moved: false });
        return;
    }
    let Some(mut current) = host.devices_ui().mini_player_drag else { return };
    if current.moved || drag.dx.hypot(drag.dy) >= DRAG_SLOP {
        let delta = (f64::from(drag.dx), f64::from(drag.dy));
        current.moved = true;
        current.live = match edge {
            Some(edge) => resize_device_mini_player(current.start, edge, delta, fit.source, fit.container),
            None => move_device_mini_player(current.start, delta, fit.source, fit.container),
        };
        host.devices_ui_mut().mini_player_drag = Some(current);
    }
    if drag.phase == Phase::Up {
        host.devices_ui_mut().mini_player_drag = None;
        if current.moved {
            let placed =
                if edge.is_some() { current.live } else { snap_device_mini_player(current.live, fit.container) };
            host.on_mini_player_layout_change(device_mini_player_geometry(placed), tx);
        }
    }
}

fn layout_key(key: &Key) -> Option<&str> {
    Some(match key {
        Key::Left => "ArrowLeft",
        Key::Right => "ArrowRight",
        Key::Up => "ArrowUp",
        Key::Down => "ArrowDown",
        Key::Text(typed) => typed,
        _ => return None,
    })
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
        let fit = Fit { source, container: MiniPlayerSize { width, height } };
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
    let mut handle = row()
        .key("mini-move-handle")
        .role("group")
        .label(format!("Move {name}"))
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .gap(4.0)
        .items_center();
    if let Some(placed) = placed {
        handle = handle
            .focusable(true)
            .child(icon(&lucide::GRIP_HORIZONTAL, 14.0).color(p.text3))
            .on_drag(move |h: &mut H, drag: &mut Drag, tx: &mut Tx| on_frame_drag(h, drag, None, placed, tx))
            .on_key(move |h: &mut H, ev, tx| {
                let mods = tx.mods();
                if mods.cmd || mods.alt || mods.ctrl {
                    return false;
                }
                let (frame, fit) = placed;
                let next = layout_key(&ev.key)
                    .and_then(|key| keyboard_device_mini_player(key, mods.shift, frame, fit.source, fit.container));
                let Some(next) = next else { return false };
                h.on_mini_player_layout_change(device_mini_player_geometry(next), tx);
                true
            });
    }
    handle = handle.child(text(name.clone()).font(t.small_strong).color(p.text).grow(1.0).min_w(0.0).truncate());

    let mut header = row()
        .key("mini-header")
        .w_full()
        .h(DEVICE_MINI_PLAYER_CHROME_HEIGHT)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .child(handle);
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
        header = header.child(button(key, label, glyph, !device_keys_ready(platform, stream_live), command));
    }
    let escape = dock.clone();
    header = header
        .child(button("mini-dock", "Dock device in its tab", &lucide::PANEL_RIGHT, false, dock))
        .child(button("mini-close", "Close floating device", &lucide::X, false, hide));

    let status = match ui.stream_status {
        ViewerStreamStatus::Live => "Live",
        ViewerStreamStatus::Offline => "Disconnected",
        ViewerStreamStatus::Connecting | ViewerStreamStatus::Reconnecting => "Connecting…",
    };
    let space = (f64::from(rect.width), f64::from(rect.height - DEVICE_MINI_PLAYER_CHROME_HEIGHT));
    let (width, height) = fitted_screen_size(source.width / source.height, space);
    let size = (width.max(1.0) as f32, height.max(1.0) as f32);
    let mut section = col()
        .key(DEVICE_MINI_PLAYER_KEY)
        .role("region")
        .role_description("floating device")
        .label(format!("{name}, floating device. Escape to put it back in its tab."))
        .absolute(rect.x, rect.y)
        .w(rect.width)
        .h(rect.height)
        .min_w(0.0)
        .min_h(0.0)
        .radius(RADII.sheet)
        .fill(p.popover)
        .paint_order(DEVICE_MINI_PLAYER_PAINT_ORDER)
        .on_key(move |h: &mut H, ev, tx| {
            // The screen sends its keys to the device; everywhere else Escape docks.
            if ev.key != Key::Escape {
                return false;
            }
            h.on_device_command(escape.clone(), tx);
            true
        })
        .child(header)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .justify_center()
                .child(mini_screen(host, &name, &target, size, live))
                .child(sr_only(text(status)).key("mini-status").role("status").label(status)),
        );
    if let Some(placed) = placed {
        for edge in MiniPlayerEdge::ALL {
            section = section.child(resize_grip(edge, rect).on_drag(move |h: &mut H, drag: &mut Drag, tx: &mut Tx| {
                on_frame_drag(h, drag, Some(edge), placed, tx);
            }));
        }
    }
    for shadow in Pal::shadows(p.elevation.dialog) {
        section = section.box_shadow(shadow);
    }
    Some(section)
}

/// An invisible strip over one edge, or a square over one corner, reaching just outside the player.
fn resize_grip(edge: MiniPlayerEdge, rect: DeviceMiniPlayerRect) -> El {
    const STRIP: f32 = 8.0;
    const STRIP_INSET: f32 = 12.0;
    const CORNER: f32 = 16.0;
    const CORNER_OUTSET: f32 = 6.0;
    let name = edge.short();
    let along = |size: f32, near: bool, far: bool| {
        if name.len() == 2 {
            (if near { -CORNER_OUTSET } else { size + CORNER_OUTSET - CORNER }, CORNER)
        } else if near || far {
            (if near { -STRIP / 2.0 } else { size - STRIP / 2.0 }, STRIP)
        } else {
            (STRIP_INSET, (size - 2.0 * STRIP_INSET).max(0.0))
        }
    };
    let (x, width) = along(rect.width, name.contains('w'), name.contains('e'));
    let (y, height) = along(rect.height, name.contains('n'), name.contains('s'));
    el().key(format!("mini-resize-{name}")).role("presentation").absolute(x, y).w(width).h(height)
}

/// The floating screen: its element is exactly the picture, so a touch lands where it is made.
/// While it has focus its keys, Escape included, go to the device.
fn mini_screen<H: DevicesHost>(host: &H, name: &str, target: &(String, String), size: (f32, f32), live: bool) -> El {
    let ui = host.devices_ui();
    let (p, t, _) = host.devices_kit();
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
    } else if ui.stream_status == ViewerStreamStatus::Offline {
        screen = screen.child(text("The simulator stream stopped.").font(t.small).color(p.text2));
    }
    for dot in touch_dots(ui, size, &p) {
        screen = screen.child(dot);
    }
    screen
}

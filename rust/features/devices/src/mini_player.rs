//! Floating device mini-player (`renderer/components/device-mini-player.tsx`).
//!
//! The player floats over this chat's area only while this chat's session is open. Closing it
//! only hides it (the simulator session stays open); Dock and Escape put it back in its tab.
//! Not ported: dragging, snapping and resizing.

use aiden_devices::shared::devices::{DeviceKind, DevicePlatform};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, Key, Tx, col, el, row, text};

use crate::host::{DevicesCommand, DevicesHost};
use crate::panel::{device_key_code, fitted_screen};

pub const DEVICE_MINI_PLAYER_KEY: &str = "device-mini-player";
/// `DEVICE_MINI_PLAYER_CHROME_HEIGHT`: the header above the screen.
pub const DEVICE_MINI_PLAYER_CHROME_HEIGHT: f32 = 36.0;
/// `z-(--z-overlay)`: above the floating browser, under the app's menus and dialogs.
const DEVICE_MINI_PLAYER_PAINT_ORDER: i16 = 49;

/// Where the player sits, in window coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceMiniPlayerRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// `deviceMiniPlayerSource(kind, null)`: the placeholder screen shape before a first frame.
pub fn device_mini_player_source(kind: DeviceKind) -> (f64, f64) {
    if kind == DeviceKind::Ipad { (820.0, 1180.0) } else { (390.0, 844.0) }
}

/// The device floating over the active chat, if any.
pub fn floating_device_kind<H: DevicesHost>(host: &H) -> Option<DeviceKind> {
    let (_, _, device) = floating_target(host)?;
    Some(device.map_or(DeviceKind::Other, |d| d.kind))
}

type FloatingTarget<'a> = (&'a str, &'a str, Option<&'a aiden_devices::shared::devices::DeviceSummary>);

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

/// Renders the floating device mini-player at `rect` when a session is floating over this chat.
pub fn device_mini_player<H: DevicesHost>(host: &H, rect: DeviceMiniPlayerRect) -> Option<El> {
    let (hid, did, device) = floating_target(host)?;
    let name = device.map_or_else(|| did.to_owned(), |d| d.name.clone());
    let platform = device.map_or(DevicePlatform::Ios, |d| d.platform);
    let (hid, did) = (hid.to_owned(), did.to_owned());
    let (p, t, reduced) = host.devices_kit();

    let status_label = host.devices_ui().stream_status.label();
    let mut header = row()
        .key("mini-header")
        .w_full()
        .h(DEVICE_MINI_PLAYER_CHROME_HEIGHT)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .child(text(status_label).key("mini-status").role("status").label(status_label).font(t.small).color(p.text2))
        .child(text(name.clone()).font(t.small_strong).color(p.text).grow(1.0).min_w(0.0).truncate());
    let actions: &[(&str, &str, &'static rune::Icon, &str)] = if platform == DevicePlatform::Android {
        &[
            ("mini-back", "Back", &lucide::ARROW_LEFT, "back"),
            ("mini-home", "Home", &lucide::HOUSE, "home"),
            ("mini-recents", "Recents", &lucide::SQUARE, "recents"),
        ]
    } else {
        &[("mini-home", "Home", &lucide::HOUSE, "home"), ("mini-rotate", "Rotate", &lucide::ROTATE_CW, "rotate")]
    };
    for (key, label, glyph, action) in actions {
        let command =
            DevicesCommand::ViewerAction { host_id: hid.clone(), device_id: did.clone(), action: (*action).to_owned() };
        header = header.child(header_button::<H>(key, label, glyph, reduced, &p, &t, command));
    }
    let dock = DevicesCommand::DockSession { host_id: hid.clone(), device_id: did.clone() };
    let hide = DevicesCommand::HideFloating { host_id: hid, device_id: did };
    let escape = dock.clone();
    header = header
        .child(header_button::<H>("mini-dock", "Dock device in its tab", &lucide::PANEL_RIGHT, reduced, &p, &t, dock))
        .child(header_button::<H>("mini-close", "Close floating device", &lucide::X, reduced, &p, &t, hide));

    let mut section = col()
        .key(DEVICE_MINI_PLAYER_KEY)
        .role("region")
        .label(name.clone())
        .absolute(rect.x, rect.y)
        .w(rect.width)
        .h(rect.height)
        .min_w(0.0)
        .min_h(0.0)
        .radius(12.0)
        .fill(p.popover)
        .paint_order(DEVICE_MINI_PLAYER_PAINT_ORDER)
        .on_key(move |h: &mut H, ev, tx| {
            if ev.key != Key::Escape {
                return false;
            }
            h.on_device_command(escape.clone(), tx);
            true
        })
        .child(header)
        .child(
            col().w_full().grow(1.0).min_h(0.0).items_center().justify_center().child(mini_screen(host, &name, rect)),
        );
    for shadow in Pal::shadows(p.elevation.dialog) {
        section = section.box_shadow(shadow);
    }
    Some(section)
}

/// The floating screen: its element is exactly the picture, so a touch lands where it is made.
/// While it has focus its keys, Escape included, go to the device.
fn mini_screen<H: DevicesHost>(host: &H, name: &str, rect: DeviceMiniPlayerRect) -> El {
    let ui = host.devices_ui();
    let (p, t, _) = host.devices_kit();
    let (host_id, device_id) = ui.floating_session.clone().unwrap_or_default();
    // The frame belongs to the selected session, which the Devices tab can change under the player.
    let live = ui.selected_session == ui.floating_session;
    let source = ui.frame_size.filter(|_| live).map_or_else(
        || device_mini_player_source(floating_device_kind(host).unwrap_or(DeviceKind::Other)),
        |(width, height)| (f64::from(width), f64::from(height)),
    );
    let (width, height) = fitted_screen(source, (rect.width, rect.height - DEVICE_MINI_PLAYER_CHROME_HEIGHT));
    let (h_key, d_key) = (host_id.clone(), device_id.clone());
    let screen = col()
        .key("mini-screen")
        .role("application")
        .label(format!("{name} screen. Click or drag to touch; type to send keys while focused."))
        .focusable(true)
        .w(width)
        .h(height)
        .items_center()
        .justify_center()
        .fill(p.well)
        .on_drag(move |h: &mut H, d: &mut rune::Drag, tx: &mut Tx| {
            let phase = match d.phase {
                rune::Phase::Down => "begin",
                rune::Phase::Move => "move",
                rune::Phase::Up => "end",
            };
            let x = f64::from(d.x / d.w.max(1.0)).clamp(0.0, 1.0);
            let y = f64::from(d.y / d.h.max(1.0)).clamp(0.0, 1.0);
            let mods = tx.mods();
            let mirrored = mods.alt && !mods.cmd && !mods.ctrl;
            let command = DevicesCommand::ViewerPointer {
                host_id: host_id.clone(),
                device_id: device_id.clone(),
                phase: phase.to_string(),
                x,
                y,
                second: mirrored.then_some((1.0 - x, 1.0 - y)),
            };
            h.on_device_command(command, tx);
        })
        .on_key(move |h: &mut H, ev, tx| {
            let Some(code) = device_key_code(&ev.key) else { return false };
            let (host_id, device_id, phase) = (h_key.clone(), d_key.clone(), "down".to_string());
            h.on_device_command(DevicesCommand::ViewerKey { host_id, device_id, code, phase }, tx);
            true
        });
    screen.child(match ui.frame.as_ref().filter(|_| live) {
        Some(frame) => {
            let label = format!("{name} screen");
            el().key("mini-frame").role("img").label(label).w_full().h_full().pixels(frame.pixels())
        }
        None => text(ui.stream_status.label()).font(t.small).color(p.text2),
    })
}

fn header_button<H: DevicesHost>(
    key: &str,
    label: &str,
    glyph: &'static rune::Icon,
    reduced: bool,
    p: &Pal,
    t: &Type,
    command: DevicesCommand,
) -> El {
    Button::<H>::new(key.to_owned(), label.to_owned())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .reduced(reduced)
        .on_press(move |h, tx: &mut Tx| h.on_device_command(command.clone(), tx))
        .build(p, t)
}

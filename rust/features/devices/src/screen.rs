//! The live screen's input, shared by the viewer and the floating player: touches, two-finger
//! gestures (`device-multitouch-layer.tsx`), keys, and the element under the pointer.

use aiden_devices::client::{
    AxNode, AxRect, DeviceScreenSize, MultiTouchMode, MultiTouchPhase, TouchPair, ax_rect_to_display, hit_test_ax,
    is_plain_cmd_v, mirror_touch_pair, multi_touch_mode,
};
use aiden_ui::{Pal, ShapeExt};
use rune::{Drag, El, GesturePhase, Key, Phase, Tx, el};

use crate::features::paste_clipboard_to_device;
use crate::host::{DevicesCommand, DevicesHost, DevicesUiState, ViewerStreamStatus};

/// Where an accessibility frame sits on the displayed screen. The decoded frame is already turned
/// upright, so its shape and `screen_orientation` describe what is drawn.
pub(crate) fn shown_ax_rect(ui: &DevicesUiState, rect: AxRect) -> AxRect {
    let screen = ui.frame_size.zip(ui.screen_orientation).map(|((width, height), orientation)| DeviceScreenSize {
        width: f64::from(width),
        height: f64::from(height),
        orientation,
    });
    ax_rect_to_display(rect, ui.ax_root, screen.as_ref())
}

fn element_under<H: DevicesHost>(host: &H, point: (f64, f64)) -> Option<AxNode> {
    let ui = host.devices_ui();
    if !ui.ax_overlay_enabled {
        return None;
    }
    hit_test_ax(host.device_ax_nodes(), point, |rect| shown_ax_rect(ui, rect)).cloned()
}

fn multi_touch_ready(ui: &DevicesUiState) -> bool {
    ui.stream_status == ViewerStreamStatus::Live && ui.input_connected
}

fn held_mode(tx: &Tx) -> Option<MultiTouchMode> {
    let mods = tx.mods();
    multi_touch_mode(mods.alt, mods.shift, mods.cmd, mods.ctrl)
}

/// Runs one gesture step and sends the touches it produced, in order.
fn send_pairs<H: DevicesHost, R>(
    host: &mut H,
    device: &(String, String),
    tx: &mut Tx,
    step: impl FnOnce(&mut DevicesUiState, &mut dyn FnMut(MultiTouchPhase, TouchPair)) -> R,
) -> R {
    let mut sent: Vec<(MultiTouchPhase, TouchPair)> = Vec::new();
    let result = step(host.devices_ui_mut(), &mut |phase, pair| sent.push((phase, pair)));
    for (phase, [first, second]) in sent {
        let command = DevicesCommand::ViewerPointer {
            host_id: device.0.clone(),
            device_id: device.1.clone(),
            phase: phase.as_str().to_owned(),
            x: first.0,
            y: first.1,
            second: Some(second),
        };
        host.on_device_command(command, tx);
    }
    result
}

fn on_screen_drag<H: DevicesHost>(host: &mut H, device: &(String, String), drag: &Drag, tx: &mut Tx) {
    let point =
        (f64::from(drag.x / drag.w.max(1.0)).clamp(0.0, 1.0), f64::from(drag.y / drag.h.max(1.0)).clamp(0.0, 1.0));
    if drag.phase == Phase::Down
        && multi_touch_ready(host.devices_ui())
        && let Some(mode) = held_mode(tx)
    {
        let pair = send_pairs(host, device, tx, |ui, sink| ui.gesture.begin(point, mode, sink));
        host.devices_ui_mut().touch_dots = pair.to_vec();
        return;
    }
    if host.devices_ui().gesture.active() {
        if drag.phase == Phase::Up {
            send_pairs(host, device, tx, |ui, sink| ui.gesture.end(sink));
            host.devices_ui_mut().touch_dots.clear();
        } else if let Some(pair) = send_pairs(host, device, tx, |ui, sink| ui.gesture.move_to(point, sink)) {
            host.devices_ui_mut().touch_dots = pair.to_vec();
        }
        return;
    }
    let phase = match drag.phase {
        Phase::Down => "begin",
        Phase::Move => "move",
        Phase::Up => "end",
    };
    let command = DevicesCommand::ViewerPointer {
        host_id: device.0.clone(),
        device_id: device.1.clone(),
        phase: phase.to_owned(),
        x: point.0,
        y: point.1,
        second: None,
    };
    host.on_device_command(command, tx);
}

/// Attaches the device's input to the screen element. `paste` is off where the Mac clipboard
/// cannot reach the device.
pub(crate) fn touch_surface<H: DevicesHost>(
    screen: El,
    device: &(String, String),
    (width, height): (f32, f32),
    paste: bool,
) -> El {
    let (dragged, keyed, pinched) = (device.clone(), device.clone(), device.clone());
    screen
        // A box still growing to its new size would stretch the picture and misplace touches.
        .instant_changes()
        .focusable(true)
        .on_drag(move |h: &mut H, drag: &mut Drag, tx: &mut Tx| on_screen_drag(h, &dragged, drag, tx))
        .on_pointer_move_local(|h: &mut H, ev, tx| {
            if ev.w <= 0.0 || ev.h <= 0.0 {
                return;
            }
            let point = (f64::from(ev.x / ev.w), f64::from(ev.y / ev.h));
            let hover = element_under(h, point);
            let preview = held_mode(tx).is_some() && !ev.pressing && multi_touch_ready(h.devices_ui());
            let ui = h.devices_ui_mut();
            ui.ax_hover_frame = hover.as_ref().map(|node| node.frame);
            ui.ax_hover = hover.map(|node| (node.label, node.role));
            // Dots show where both fingers would land while Option is held.
            if !ui.gesture.active() && !ui.pinch.active() {
                ui.touch_dots = if preview { mirror_touch_pair(point.0, point.1).to_vec() } else { Vec::new() };
            }
        })
        .on_hover_change(|h: &mut H, inside, _tx| {
            let ui = h.devices_ui_mut();
            if !inside && !ui.gesture.active() && !ui.pinch.active() {
                ui.ax_hover = None;
                ui.touch_dots.clear();
            }
        })
        .on_magnify(move |h: &mut H, ev, tx| {
            if !multi_touch_ready(h.devices_ui()) {
                return false;
            }
            if ev.delta > -1.0 && ev.delta != 0.0 {
                let point = (f64::from(ev.x / width.max(1.0)), f64::from(ev.y / height.max(1.0)));
                // Chromium reports a pinch as a wheel event of this size, which the sensitivity is tuned for.
                let delta_y = -100.0 * f64::from(1.0 + ev.delta).ln();
                let now = h.devices_now_ms();
                let pair = send_pairs(h, &pinched, tx, |ui, sink| ui.pinch.wheel(delta_y, point, now, sink));
                h.devices_ui_mut().touch_dots = pair.to_vec();
            }
            if ev.wheel || ev.phase == GesturePhase::Ended {
                send_pairs(h, &pinched, tx, |ui, sink| ui.pinch.cancel(sink));
                h.devices_ui_mut().touch_dots.clear();
            }
            true
        })
        .on_key(move |h: &mut H, ev, tx| {
            let mods = tx.mods();
            if paste
                && let Key::Text(typed) = &ev.key
                && is_plain_cmd_v(typed, mods.cmd, mods.ctrl, mods.alt, mods.shift)
            {
                paste_clipboard_to_device::<H>(&keyed, tx);
                return true;
            }
            // Tab and Command shortcuts stay with the app, so keyboard users can always leave.
            if mods.cmd {
                return false;
            }
            let Some(code) = device_key_code(&ev.key) else { return false };
            let (host_id, device_id) = keyed.clone();
            let phase = "down".to_owned();
            h.on_device_command(DevicesCommand::ViewerKey { host_id, device_id, code, phase }, tx);
            true
        })
}

/// Where the two fingers are, over a `width` × `height` point screen.
pub(crate) fn touch_dots(ui: &DevicesUiState, (width, height): (f32, f32), p: &Pal) -> Vec<El> {
    const SIZE: f32 = 16.0;
    let dot = |(index, (x, y)): (usize, &(f64, f64))| {
        el().key(format!("device-touch-dot-{index}"))
            .absolute(*x as f32 * width - SIZE / 2.0, *y as f32 * height - SIZE / 2.0)
            .size(SIZE, SIZE)
            .circle()
            .fill(p.accent)
    };
    ui.touch_dots.iter().enumerate().map(dot).collect()
}

/// The `KeyboardEvent.code` a focused screen sends for `key` (`text:<typed>` for characters);
/// `None` for keys that stay with the app.
fn device_key_code(key: &Key) -> Option<String> {
    let code = match key {
        Key::Text(typed) => return Some(format!("text:{typed}")),
        Key::Enter => "Enter",
        Key::Escape => "Escape",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Up => "ArrowUp",
        Key::Down => "ArrowDown",
        Key::Left => "ArrowLeft",
        Key::Right => "ArrowRight",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        _ => return None,
    };
    Some(code.to_owned())
}

//! 1:1 Rune port of `renderer/components/remote-connection-popover.tsx`:
//! `RemoteConnectionPopover` and `DeviceRow`.

use aiden_peer::hosts::sidebar_remote_groups::local_computer_noun;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, icon, row, text};

pub const REMOTE_CONNECTION_TRIGGER_KEY: &str = "remote-connection-popover-trigger";
pub const REMOTE_CONNECTION_CONTENT_KEY: &str = "remote-connection-popover-content";
pub const REMOTE_CONNECTION_MANAGE_KEY: &str = "remote-connection-manage";

/// Minimal device view rendered inside `RemoteConnectionPopover` (mirrors `AidenRemoteDeviceView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopoverRemoteDevice {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub last_seen_at: i64,
    pub revoked_at: Option<i64>,
}

/// Grouped devices for `RemoteConnectionPopover`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PopoverDeviceGroups {
    pub active: Vec<PopoverRemoteDevice>,
    pub pending: Vec<PopoverRemoteDevice>,
    pub inactive: Vec<PopoverRemoteDevice>,
    pub previous: Vec<PopoverRemoteDevice>,
}

/// Snapshot fed into `RemoteConnectionPopover`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteConnectionPopoverSnapshot {
    pub loading: bool,
    pub available: bool,
    pub enabled: bool,
    pub running: bool,
    pub error: Option<String>,
    pub groups: PopoverDeviceGroups,
    pub total_device_count: usize,
    pub now_ms: i64,
    pub platform: Option<String>,
    pub settings_blocked_reason: Option<String>,
}

/// Transient UI state for `RemoteConnectionPopover`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteConnectionPopoverState {
    pub open: bool,
    pub previous_open: bool,
}

/// `remoteDeviceTypeLabel`.
pub fn remote_device_type_label(device_type: &str) -> &'static str {
    match device_type {
        "iphone" => "iPhone",
        "ipad" => "iPad",
        "android" => "Android device",
        "mac" => "Mac",
        "linux" => "Linux",
        _ => "Device",
    }
}

/// `relativeSeen`.
pub fn relative_seen(timestamp_ms: i64, now_ms: i64) -> String {
    let elapsed = (now_ms - timestamp_ms).max(0);
    if elapsed < 60_000 {
        return "Just now".to_owned();
    }
    let minutes = elapsed / 60_000;
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours} hr{} ago", if hours == 1 { "" } else { "s" });
    }
    let days = hours / 24;
    format!("{days} day{} ago", if days == 1 { "" } else { "s" })
}

/// `remoteConnectionSummary`.
pub fn remote_connection_summary(snapshot: &RemoteConnectionPopoverSnapshot) -> String {
    if !snapshot.available {
        return if snapshot.loading { "Checking".to_owned() } else { "Unavailable".to_owned() };
    }
    if snapshot.error.is_some() || (snapshot.enabled && !snapshot.running) {
        return "Attention needed".to_owned();
    }
    if !snapshot.enabled {
        return "Off".to_owned();
    }
    let active = snapshot.groups.active.len();
    if active == 0 { "Ready · No active devices".to_owned() } else { format!("{active} recently active") }
}

/// `DeviceRow`.
pub fn device_row(device: &PopoverRemoteDevice, state: &str, now_ms: i64, p: &Pal, t: &Type) -> El {
    let glyph = match device.device_type.as_str() {
        "mac" | "linux" => &aiden_icons::lucide::LAPTOP,
        "ipad" => &aiden_icons::lucide::TABLET,
        _ => &aiden_icons::lucide::SMARTPHONE,
    };
    let ts = if state == "previous" { device.revoked_at.unwrap_or(device.last_seen_at) } else { device.last_seen_at };
    let detail = match state {
        "previous" => format!("Removed {}", relative_seen(ts, now_ms)),
        "pending" => "Finishing connection · Waiting for the first authenticated connection".to_owned(),
        _ => format!("Last seen {}", relative_seen(ts, now_ms)),
    };
    let dot_color = if state == "active" { p.status(Tone::Green).ink } else { p.text3 };
    row()
        .key(format!("remote-device-row-{state}-{}", device.id))
        .w_full()
        .items_center()
        .gap(10.0)
        .px(12.0)
        .py(6.0)
        .radius(8.0)
        .child(icon(glyph, 16.0).color(p.text2).a11y_hidden())
        .child(col().min_w(0.0).grow(1.0).child(text(device.name.clone()).font(t.small_strong).color(p.text)).child(
            text(format!("{} · {detail}", remote_device_type_label(&device.device_type))).font(t.small).color(p.text2),
        ))
        .child(el().w(8.0).h(8.0).radius(999.0).fill(dot_color).a11y_hidden())
}

fn device_group(
    label: &str,
    devices: &[PopoverRemoteDevice],
    state: &str,
    now_ms: i64,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if devices.is_empty() {
        return None;
    }
    let mut section =
        col().key(format!("remote-device-group-{state}")).role("region").label(label.to_owned()).w_full().child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .px(8.0)
                .pt(8.0)
                .pb(4.0)
                .child(text(label.to_owned()).font(t.small_strong_plain).color(p.text3))
                .child(text(devices.len().to_string()).font(t.small_strong_plain).color(p.text3)),
        );
    for dev in devices {
        section = section.child(device_row(dev, state, now_ms, p, t));
    }
    Some(section)
}

/// `RemoteConnectionPopover`.
pub fn remote_connection_popover<S: 'static>(
    snapshot: &RemoteConnectionPopoverSnapshot,
    state: &RemoteConnectionPopoverState,
    on_toggle_open: impl Fn(&mut S, &mut Tx) + 'static,
    on_toggle_previous: impl Fn(&mut S, &mut Tx) + 'static,
    on_manage: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let summary = remote_connection_summary(snapshot);
    let dot_color = if snapshot.error.is_some() || (snapshot.enabled && !snapshot.running) {
        p.status(Tone::Red).ink
    } else if !snapshot.groups.active.is_empty() {
        p.status(Tone::Green).ink
    } else if snapshot.running {
        p.accent
    } else {
        p.text3
    };

    let status_dot = el()
        .pin(None, None, Some(4.0), Some(4.0))
        .size(8.0, 8.0)
        .radius(RADII.pill)
        .fill(dot_color)
        .box_shadow(rune::Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: 2.0, color: p.sidebar, inset: false })
        .a11y_hidden();

    let trigger = Button::<S>::new(REMOTE_CONNECTION_TRIGGER_KEY, format!("Device connections · {summary}"))
        .variant(Variant::Transparent)
        .size(Size::Large)
        .icon(&aiden_icons::lucide::SMARTPHONE)
        .icon_only()
        .on_press(on_toggle_open)
        .build(p, t)
        .help("Device connections")
        .child(status_dot);

    let mut container = col().key("remote-connection-popover").child(trigger);

    if state.open {
        let mut header = col().w_full().px(20.0).py(12.0).border_sides([0.0, 0.0, 1.0, 0.0], p.separator).child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .child(text("Device connections").font(t.strong).color(p.text))
                        .child(text(summary).font(t.small).color(p.text2)),
                )
                .child(el().w(10.0).h(10.0).radius(999.0).fill(dot_color).a11y_hidden()),
        );
        if let Some(err) = &snapshot.error {
            header = header.child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink).mt(8.0).wrap());
        }

        let mut body = col().w_full().max_h(288.0).px(8.0).py(8.0);
        if snapshot.loading {
            body = body.child(text("Checking device connections…").font(t.small).color(p.text2).px(12.0).py(12.0));
        } else if !snapshot.available {
            body = body.child(text("Connection status is unavailable.").font(t.small).color(p.text2).px(12.0).py(12.0));
        } else if snapshot.total_device_count == 0 {
            let noun = local_computer_noun(snapshot.platform.as_deref());
            body = body.child(
                text(format!("No devices have been paired with this {noun}."))
                    .font(t.small)
                    .color(p.text2)
                    .px(12.0)
                    .py(12.0)
                    .wrap(),
            );
        } else {
            if let Some(g) = device_group("Recently active", &snapshot.groups.active, "active", snapshot.now_ms, p, t) {
                body = body.child(g);
            }
            if let Some(g) = device_group("Finishing", &snapshot.groups.pending, "pending", snapshot.now_ms, p, t) {
                body = body.child(g);
            }
            if let Some(g) = device_group("Inactive", &snapshot.groups.inactive, "inactive", snapshot.now_ms, p, t) {
                body = body.child(g);
            }
            if !snapshot.groups.previous.is_empty() {
                let prev_count = snapshot.groups.previous.len();
                let mut prev = col().w_full().mt(4.0).child(
                    Button::<S>::new("remote-previous-toggle", format!("Previous {prev_count}"))
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(on_toggle_previous)
                        .build(p, t),
                );
                if state.previous_open {
                    for dev in &snapshot.groups.previous {
                        prev = prev.child(device_row(dev, "previous", snapshot.now_ms, p, t));
                    }
                }
                body = body.child(prev);
            }
        }

        let footer = row().w_full().px(12.0).py(10.0).border_sides([1.0, 0.0, 0.0, 0.0], p.separator).child(
            Button::<S>::new(REMOTE_CONNECTION_MANAGE_KEY, "Add or manage connections")
                .variant(Variant::Transparent)
                .icon(&aiden_icons::lucide::SMARTPHONE)
                .disabled(snapshot.settings_blocked_reason.is_some())
                .on_press(on_manage)
                .build(p, t),
        );

        let popover = col()
            .key(REMOTE_CONNECTION_CONTENT_KEY)
            .role("dialog")
            .label("Device connections")
            .w(320.0)
            .radius(RADII.card)
            .fill(p.popover)
            .child(header)
            .child(body)
            .child(footer);

        container = container.child(popover);
    }

    container
}

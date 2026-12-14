//! 1:1 Rune port of `renderer/components/sidebar-remote.tsx`:
//! `RemoteHostChip`, `RemoteHostMarker`, `MachineBadges`, `MachineFilterChip`,
//! `RemoteHostStatusRow`, `RemoteHostStatusList`.

use aiden_peer::hosts::host_chat_adapter::HostAvailability;
use aiden_peer::hosts::sidebar_remote_groups::{SidebarHost, SidebarMachineFilter};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, icon, row, text};

/// `remoteHostMarkerLabel`.
pub fn remote_host_marker_label(host_label: &str, stale: bool) -> String {
    if stale { format!("On {host_label}, offline") } else { format!("On {host_label}") }
}

/// `remoteHostAvailabilityLabel`.
pub fn remote_host_availability_label(host: &SidebarHost) -> &'static str {
    match host.availability {
        HostAvailability::Online => "Connected",
        HostAvailability::Connecting => "Connecting…",
        HostAvailability::Blocked => "Needs re-pairing",
        HostAvailability::Offline => "Offline",
    }
}

/// `RemoteHostChip`: sits beside a paired computer's chat title where a local chat shows its workspace.
pub fn remote_host_chip(host: &SidebarHost, p: &Pal, t: &Type) -> El {
    let status = remote_host_availability_label(host);
    let blocked = host.availability == HostAvailability::Blocked;
    let offline = host.availability == HostAvailability::Offline;
    let glyph = if blocked {
        &aiden_icons::lucide::KEY_ROUND
    } else if offline {
        &aiden_icons::lucide::CLOUD_OFF
    } else {
        &aiden_icons::lucide::GLOBE
    };
    let fill = if blocked {
        p.status(Tone::Red).surface
    } else if offline {
        p.status(Tone::Warning).surface
    } else {
        p.control
    };
    let icon_color = if blocked {
        p.status(Tone::Red).ink
    } else if offline {
        p.status(Tone::Warning).ink
    } else {
        p.text2
    };
    let label_color = if blocked || offline { p.text } else { p.text2 };
    let display = if host.availability == HostAvailability::Online {
        host.label.clone()
    } else {
        format!("{} · {status}", host.label)
    };
    row()
        .key(format!("remote-host-chip-{}", host.id))
        .label(format!("Runs on {} · {status}", host.label))
        .min_h(28.0)
        .max_w(224.0)
        .items_center()
        .gap(4.0)
        .px(8.0)
        .py(2.0)
        .radius(RADII.control)
        .fill(fill)
        .child(icon(glyph, 14.0).color(icon_color).a11y_hidden())
        .child(text(display).font(t.small).color(label_color).min_w(0.0).shrink())
}

/// `RemoteHostMarker`: soft globe marking a row as living on another machine.
pub fn remote_host_marker(host_label: &str, stale: bool, p: &Pal) -> El {
    let label = remote_host_marker_label(host_label, stale);
    row()
        .key(format!("remote-host-marker-{host_label}"))
        .role("img")
        .label(label)
        .w(20.0)
        .h(20.0)
        .items_center()
        .justify_center()
        .child(icon(&aiden_icons::lucide::GLOBE, 14.0).color(p.text3).a11y_hidden())
}

/// `MachineBadges`: small pills naming each machine in a cross-machine group (`None` when `< 2`).
pub fn machine_badges(labels: &[String], p: &Pal, t: &Type) -> Option<El> {
    if labels.len() < 2 {
        return None;
    }
    let mut r =
        row().key("machine-badges").label(format!("On {}", labels.join(", "))).items_center().flex_wrap().gap(4.0);
    for label in labels {
        r = r.child(
            row()
                .key(format!("machine-badge-{label}"))
                .a11y_hidden()
                .h(16.0)
                .items_center()
                .px(6.0)
                .radius(999.0)
                .fill(p.control)
                .child(text(label.clone()).font(t.small_strong).color(p.text3)),
        );
    }
    Some(r)
}

/// `MachineFilterChip`: compact header chip shown while the sidebar lists one machine only.
pub fn machine_filter_chip<S: 'static>(
    label: &str,
    on_clear: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let clear_label = format!("Show all computers instead of {label} only");
    row()
        .key("machine-filter-chip")
        .h(24.0)
        .items_center()
        .gap(2.0)
        .pl(8.0)
        .radius(999.0)
        .fill(p.control)
        .child(text(label.to_owned()).font(t.small_strong).color(p.text2))
        .child(
            Button::<S>::new("machine-filter-clear", clear_label)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::X)
                .icon_only()
                .on_press(on_clear)
                .build(p, t),
        )
}

fn shown_by_filter(host: &SidebarHost, filter: &SidebarMachineFilter) -> bool {
    match filter {
        SidebarMachineFilter::All => true,
        SidebarMachineFilter::Host(id) => id == &host.id,
        SidebarMachineFilter::Local => false,
    }
}

/// `RemoteHostStatusRow`: single offline or blocked host banner in the sidebar.
pub fn remote_host_status_row<S: 'static>(
    host: &SidebarHost,
    reconnecting: bool,
    on_reconnect: impl Fn(&mut S, &str, &mut Tx) + 'static,
    on_manage: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let blocked = host.availability == HostAvailability::Blocked;
    let fill = if blocked { p.status(Tone::Red).surface } else { p.status(Tone::Warning).surface };
    let glyph = if blocked { &aiden_icons::lucide::KEY_ROUND } else { &aiden_icons::lucide::CLOUD_OFF };
    let glyph_color = if blocked { p.status(Tone::Red).ink } else { p.status(Tone::Warning).ink };
    let suffix = if blocked { "Needs re-pairing" } else { "Offline" };
    let host_id = host.id.clone();

    let action = if blocked {
        Button::<S>::new(
            format!("remote-status-manage-{}", host.id),
            format!("Open Connections to re-pair {}", host.label),
        )
        .variant(Variant::Transparent)
        .size(Size::Small)
        .on_press(on_manage)
        .build(p, t)
    } else {
        let mut btn =
            Button::<S>::new(format!("remote-status-reconnect-{}", host.id), format!("Reconnect to {}", host.label))
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(reconnecting)
                .on_press(move |s: &mut S, tx: &mut Tx| on_reconnect(s, &host_id, tx));
        if reconnecting {
            btn = btn.icon(&aiden_icons::lucide::LOADER_CIRCLE);
        }
        btn.build(p, t)
    };

    row()
        .key(format!("remote-host-status-{}", host.id))
        .role("status")
        .w_full()
        .min_h(32.0)
        .items_center()
        .gap(8.0)
        .radius(RADII.control)
        .fill(fill)
        .py(4.0)
        .pl(10.0)
        .pr(4.0)
        .child(icon(glyph, 14.0).color(glyph_color).a11y_hidden())
        .child(text(format!("{} · {suffix}", host.label)).font(t.small).color(p.text).grow(1.0).min_w(0.0).shrink())
        .child(action)
}

/// `RemoteHostStatusList`: offline and blocked hosts currently shown by the machine filter.
pub fn remote_host_status_list<S: 'static>(
    hosts: &[SidebarHost],
    filter: &SidebarMachineFilter,
    reconnecting_host_id: Option<&str>,
    on_reconnect: impl Fn(&mut S, &str, &mut Tx) + Clone + 'static,
    on_manage: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let unavailable: Vec<&SidebarHost> = hosts
        .iter()
        .filter(|h| {
            matches!(h.availability, HostAvailability::Offline | HostAvailability::Blocked)
                && shown_by_filter(h, filter)
        })
        .collect();
    if unavailable.is_empty() {
        return None;
    }
    let mut group = col()
        .key("remote-host-status-list")
        .role("group")
        .label("Unavailable computers")
        .w_full()
        .gap(4.0)
        .px(10.0)
        .pb(8.0);
    for host in unavailable {
        let reconnecting = reconnecting_host_id == Some(host.id.as_str());
        group = group.child(remote_host_status_row(host, reconnecting, on_reconnect.clone(), on_manage.clone(), p, t));
    }
    Some(group)
}

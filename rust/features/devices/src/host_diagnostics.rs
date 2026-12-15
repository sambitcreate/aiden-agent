//! Device host diagnostics (`renderer/components/device-host-diagnostics.tsx`).

use aiden_devices::shared::device_ssh_hosts::{DeviceToolVersion, previous_tool_version};
use aiden_devices::shared::devices::{DeviceHostInfo, DeviceHostKind, DeviceHostStatus};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use rune::{El, col, row, text};

use crate::features::tools_section;
use crate::host::{DevicesCommand, DevicesHost};

/// Labels shown in the per-host tool version table (`DEVICE_TOOL_LABELS`).
pub const DEVICE_TOOL_LABEL_HUB: &str = "Device hub";
pub const DEVICE_TOOL_LABEL_AGENT: &str = "Agent tools";

/// One line for a helper: what runs, what is pinned, and whether an update is waiting (`toolVersionSummary`).
pub fn tool_version_summary(tool: Option<&DeviceToolVersion>) -> String {
    let Some(tool) = tool else {
        return "Not checked yet".to_owned();
    };
    let pinned_installed = tool.installed_versions.iter().any(|v| v == &tool.required_version);
    if let Some(running) = tool.running_version.as_deref() {
        return if running == tool.required_version {
            format!("{running}, running")
        } else {
            format!("{running} running, {} required", tool.required_version)
        };
    }
    if pinned_installed {
        return format!("{}, installed", tool.required_version);
    }
    match previous_tool_version(tool) {
        Some(previous) => format!("{previous} installed, {} required", tool.required_version),
        None => "Not installed".to_owned(),
    }
}

/// Human-readable status text for a host (`hostStatusText`).
pub fn host_status_text(host: &DeviceHostInfo) -> String {
    if let Some(detail) = host.detail.as_deref() {
        return detail.to_owned();
    }
    match host.status {
        DeviceHostStatus::Disabled => "Turned off for this build.",
        DeviceHostStatus::NeedsConsent => "Not set up.",
        DeviceHostStatus::Installing => "Installing helpers…",
        DeviceHostStatus::Starting => "Starting helpers…",
        DeviceHostStatus::Ready => "Ready.",
        DeviceHostStatus::Stopped => "Not running.",
        DeviceHostStatus::Unavailable => "Unavailable.",
        DeviceHostStatus::Error => "Stopped with an error.",
    }
    .to_owned()
}

/// Hosts with something to report: an install/start in progress or a failure the user can retry.
pub fn hosts_needing_attention(hosts: &[DeviceHostInfo]) -> Vec<&DeviceHostInfo> {
    hosts
        .iter()
        .filter(|host| {
            matches!(host.status, DeviceHostStatus::Installing | DeviceHostStatus::Starting | DeviceHostStatus::Error)
        })
        .collect()
}

/// A Retry in flight blocks every other one, as `useDeviceHostRetry` does.
fn retry_pending<H: DevicesHost>(host: &H) -> bool {
    host.devices_ui().maintenance.in_progress
}

/// Install and update progress per host, with Retry on a failure. Renders nothing when all is quiet (`DeviceHostUpdates`).
pub fn device_host_updates<H: DevicesHost>(host: &H, hosts: &[DeviceHostInfo]) -> Option<El> {
    let (p, t, reduced) = host.devices_kit();
    let shown = hosts_needing_attention(hosts);
    if shown.is_empty() {
        return None;
    }
    let mut list = col().key("device-host-updates").role("list").label("Helper updates").w_full().gap(8.0);
    for info in shown {
        let failed = info.status == DeviceHostStatus::Error;
        let status = host_status_text(info);
        let mut details = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(text(info.name.clone()).font(t.small_strong).color(p.text).truncate())
            .child(text(status.clone()).font(t.small).color(if failed { p.status(Tone::Red).ink } else { p.text2 }));
        if failed {
            details = details.child(
                text("Check the connection and network access, then retry. Your settings are kept.")
                    .font(t.small)
                    .color(p.text2),
            );
        }
        let mut item = row()
            .key(format!("host-update-{}", info.id))
            .role(if failed { "alert" } else { "status" })
            .label(format!("{}. {status}", info.name))
            .w_full()
            .gap(12.0)
            .px(12.0)
            .py(8.0)
            .fill(p.control)
            .radius(RADII.control)
            .child(details);
        if failed {
            let host_id = info.id.clone();
            item = item.child(
                Button::<H>::new(format!("host-update-retry-{}", info.id), "Retry")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .icon(&lucide::ROTATE_CW)
                    .reduced(reduced)
                    .disabled(retry_pending(host))
                    .aria_label(format!("Retry {}", info.name))
                    .on_press(move |h, tx| {
                        h.on_device_command(DevicesCommand::StartHost { host_id: host_id.clone() }, tx);
                    })
                    .build(&p, &t),
            );
        }
        list = list.child(item);
    }
    Some(list)
}

/// A compact per-host summary: status, helper versions, and any update in progress (`DeviceHostDiagnosticsView`).
pub fn device_host_diagnostics_view<H: DevicesHost>(host: &H, hosts: &[DeviceHostInfo]) -> Option<El> {
    if hosts.is_empty() {
        return None;
    }
    let (p, t, _) = host.devices_kit();
    let red = p.status(Tone::Red).ink;
    let mut root = tools_section("device-host-diagnostics-view", "Host diagnostics", &p, &t);
    if let Some(updates) = device_host_updates(host, hosts) {
        root = root.child(updates);
    }
    for info in hosts {
        let mut card = col()
            .key(format!("diag-view-host-{}", info.id))
            .w_full()
            .gap(2.0)
            .child(text(info.name.clone()).font(t.small_strong).color(p.text))
            .child(text(host_status_text(info)).font(t.small).color(p.text2));
        if info.kind != DeviceHostKind::Peer {
            let tools = info.tools.as_ref();
            for (label, tool) in [
                (DEVICE_TOOL_LABEL_HUB, tools.map(|tools| &tools.hub)),
                (DEVICE_TOOL_LABEL_AGENT, tools.map(|tools| &tools.agent)),
            ] {
                card = card.child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(12.0)
                        .child(text(label).font(t.small).color(p.text2))
                        .child(text(tool_version_summary(tool)).font(t.code).color(p.text)),
                );
            }
            if let Some(error) = info.tool_inspection_error.as_deref() {
                card = card.child(text(error.to_owned()).font(t.small).color(red));
            }
        }
        root = root.child(card);
    }
    Some(root)
}

/// The diagnostics of every host the service knows, as the drawer and the panel's waiting states
/// show them. Renders nothing before the first read (`DeviceHostDiagnostics`).
pub fn device_host_diagnostics<H: DevicesHost>(host: &H) -> Option<El> {
    device_host_diagnostics_view(host, &host.device_state()?.hosts)
}

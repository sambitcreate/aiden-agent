//! Device host diagnostics (`renderer/components/device-host-diagnostics.tsx`).

use aiden_devices::shared::device_ssh_hosts::DeviceToolVersion;
use aiden_devices::shared::devices::{DeviceHostInfo, DeviceHostKind};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};

use crate::host::HostMaintenanceUi;

/// Formats a tool version status line: what runs, what is installed, and what is required.
pub fn format_tool_version_line(name: &str, status: &DeviceToolVersion) -> String {
    let running = status.running_version.as_deref();
    let installed =
        if status.installed_versions.is_empty() { None } else { Some(status.installed_versions.join(", ")) };
    let required = status.required_version.as_str();
    match (running, installed) {
        (Some(r), Some(ins)) => {
            format!("{name}: running {r} (installed {ins}, required {required})")
        }
        (Some(r), None) => format!("{name}: running {r} (required {required})"),
        (None, Some(ins)) => format!("{name}: installed {ins} (required {required})"),
        (None, None) => format!("{name}: not installed (required {required})"),
    }
}

/// Renders host diagnostics for all hosts; quiet hosts render nothing.
pub fn device_host_diagnostics(
    p: &Pal,
    t: &Type,
    hosts: &[DeviceHostInfo],
    maintenance_by_host: &std::collections::BTreeMap<String, HostMaintenanceUi>,
) -> El {
    let mut root = col().key("device-host-diagnostics").gap(8.0);
    for h in hosts {
        let maint = maintenance_by_host.get(&h.id);
        let has_tools = h.tools.is_some();
        let has_err = h.tool_inspection_error.is_some();
        let has_maint = maint.is_some_and(|m| m.in_progress || m.last_error.is_some());

        if !has_tools && !has_err && !has_maint {
            continue;
        }

        let mut card = col().key(format!("diag-host-{}", h.id)).gap(4.0);
        card = card.child(text(h.name.clone()).font(t.strong).color(p.text));

        if let Some(tools) = &h.tools {
            card = card
                .child(text(format_tool_version_line("device-hub", &tools.hub)).font(t.small).color(p.text2))
                .child(text(format_tool_version_line("agent-device", &tools.agent)).font(t.small).color(p.text2));
        }

        if let Some(err) = &h.tool_inspection_error {
            card = card.child(text(err.clone()).font(t.small).color(p.text));
        }

        if let Some(m) = maint {
            if m.in_progress {
                let label = m.active_action.clone().unwrap_or_else(|| "Updating helper tools…".to_owned());
                card = card.child(text(label).font(t.small).color(p.text2));
            }
            if let Some(err) = &m.last_error {
                card = card.child(
                    row().gap(6.0).child(text(err.clone()).font(t.small).color(p.text)).child(
                        Button::<()>::new(format!("diag-retry-{}", h.id), "Retry")
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .build(p, t),
                    ),
                );
            }
        }

        if h.kind == DeviceHostKind::Peer {
            card = card.child(text("Managed on that Mac.").font(t.small).color(p.text2));
        }

        root = root.child(card);
    }
    root
}

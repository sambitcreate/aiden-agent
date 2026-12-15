//! Settings → Simulators & SSH hosts (`renderer/components/settings/simulator-{settings,ssh-hosts}.tsx`).

use aiden_devices::shared::device_ssh_hosts::{
    DeviceToolVersions, SshDeviceHostConfig, SshDeviceHostDraft, validate_ssh_device_host_draft,
};
use aiden_devices::shared::devices::{DeviceHostKind, DeviceHostStatus, LOCAL_DEVICE_HOST_ID};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};

use crate::host::{DevicesCommand, DevicesHost, HostMaintenanceUi, ToolUpdateNotice};
use crate::host_diagnostics::format_tool_version_line;

/// Display row for an SSH host in Settings → Simulators.
#[derive(Debug, Clone)]
pub struct SshHostRowState {
    pub config: SshDeviceHostConfig,
    pub status: DeviceHostStatus,
    pub error: Option<String>,
    pub last_check_message: Option<String>,
    pub tools: Option<DeviceToolVersions>,
    pub updates: Vec<ToolUpdateNotice>,
    pub maintenance: HostMaintenanceUi,
}

/// Returns whether the Simulator destination is visible in Settings.
pub fn simulator_settings_visible(has_devices_capability: bool) -> bool {
    has_devices_capability
}

/// Renders Settings → Simulators.
pub fn simulator_settings<H: DevicesHost>(host: &H, has_devices_capability: bool) -> El {
    let (p, t, reduced) = host.devices_kit();
    if !has_devices_capability {
        return col()
            .key("simulator-settings-unavailable")
            .px(16.0)
            .py(16.0)
            .child(text("Simulators are not available in this build.").font(t.regular).color(p.text2));
    }

    let Some(state) = host.device_state() else {
        return col()
            .key("simulator-settings-loading")
            .px(16.0)
            .py(16.0)
            .child(text("Loading simulator settings…").font(t.regular).color(p.text2));
    };

    if state.host_status == DeviceHostStatus::Unavailable {
        let reason =
            state.unavailable_reason.clone().unwrap_or_else(|| "Simulators are not supported on this Mac.".to_owned());
        return col()
            .key("simulator-settings-unsupported")
            .px(16.0)
            .py(16.0)
            .child(text(reason).font(t.regular).color(p.text2));
    }

    let ui = host.devices_ui();
    let pending = ui.maintenance.in_progress;
    let mut root = col().key("simulator-settings").px(16.0).py(16.0).gap(12.0);
    root = root.child(text("Simulators").font(t.heading2).color(p.text));

    let local_err = state
        .host_statuses
        .get(LOCAL_DEVICE_HOST_ID)
        .and_then(|s| s.detail.clone())
        .or_else(|| ui.maintenance.last_error.clone());
    if let Some(err) = local_err {
        let mut err_row = row().gap(8.0).child(text(err).font(t.small).color(p.text));
        if state.host_status == DeviceHostStatus::Error && state.consent.streaming {
            err_row = err_row.child(
                Button::<H>::new("sim-settings-retry", "Retry")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .reduced(reduced)
                    .on_press(|h, tx| h.on_device_command(DevicesCommand::Refresh, tx))
                    .build(&p, &t),
            );
        }
        root = root.child(err_row);
    }

    let enabled = state.consent.streaming;
    root = root.child(
        row()
            .key("sim-settings-permission-streaming")
            .gap(8.0)
            .child(text("Simulator streaming").font(t.strong).color(p.text))
            .child(text("Run the pinned device hub on this Mac so you can view and control iOS Simulators in the Environment panel.").font(t.small).color(p.text2))
            .child(
                Button::<H>::new("sim-settings-streaming", if enabled { "Turn off simulator streaming" } else { "Enable simulator streaming" })
                    .variant(if enabled { Variant::Accent } else { Variant::Muted })
                    .size(Size::Small)
                    .reduced(reduced)
                    .disabled(pending)
                    .on_press(move |h, tx| {
                        h.on_device_command(DevicesCommand::SetEnabled { enabled: !enabled }, tx);
                    })
                    .build(&p, &t),
            ),
    );

    let agent_on = state.consent.agent_access;
    root = root.child(
        row()
            .key("sim-settings-permission-agent")
            .gap(8.0)
            .child(text("Agent access").font(t.strong).color(p.text))
            .child(text("In chats, Aiden can open a simulator and tap, type, and install apps with agent-device while you watch.").font(t.small).color(p.text2))
            .child(
                Button::<H>::new("sim-settings-agent-access", if agent_on { "Turn off agent access" } else { "Allow agent access" })
                    .variant(if agent_on { Variant::Accent } else { Variant::Muted })
                    .size(Size::Small)
                    .reduced(reduced)
                    .disabled(pending || !enabled)
                    .on_press(move |h, tx| {
                        h.on_device_command(DevicesCommand::SetAgentAccess { enabled: !agent_on }, tx);
                    })
                    .build(&p, &t),
            ),
    );

    let share_on = state.consent.peer_sharing;
    root = root.child(
        row()
            .key("sim-settings-permission-peer")
            .gap(8.0)
            .child(text("Share with paired Macs").font(t.strong).color(p.text))
            .child(
                Button::<H>::new(
                    "sim-settings-share",
                    if share_on { "Turn off sharing with paired Macs" } else { "Share with paired Macs" },
                )
                .variant(if share_on { Variant::Accent } else { Variant::Muted })
                .size(Size::Small)
                .reduced(reduced)
                .disabled(pending || !enabled)
                .on_press(move |h, tx| {
                    h.on_device_command(DevicesCommand::SetShareWithPairedHosts { enabled: !share_on }, tx);
                })
                .build(&p, &t),
            ),
    );

    let mobile_share = state.consent.mobile_sharing;
    root = root.child(
        row()
            .key("sim-settings-permission-mobile")
            .gap(8.0)
            .child(text("Share with Aiden On The Go").font(t.strong).color(p.text))
            .child(
                Button::<H>::new("sim-settings-mobile-sharing", "Share with Aiden On The Go")
                    .variant(if mobile_share { Variant::Accent } else { Variant::Muted })
                    .size(Size::Small)
                    .reduced(reduced)
                    .disabled(pending || !enabled)
                    .on_press(move |h, tx| {
                        h.on_device_command(DevicesCommand::SetMobileSharing { enabled: !mobile_share }, tx);
                    })
                    .build(&p, &t),
            ),
    );

    let auto_float = ui.auto_show_floating;
    root = root.child(
        row()
            .key("sim-settings-workspace")
            .gap(8.0)
            .child(text("Auto-show floating device").font(t.strong).color(p.text))
            .child(
                Button::<H>::new("sim-settings-auto-float", "Auto-show floating device")
                    .variant(if auto_float { Variant::Accent } else { Variant::Muted })
                    .size(Size::Small)
                    .reduced(reduced)
                    .disabled(pending)
                    .on_press(move |h, tx| {
                        h.on_device_command(DevicesCommand::SetAutoShowFloating { enabled: !auto_float }, tx);
                    })
                    .build(&p, &t),
            ),
    );

    let local_tools = state.hosts.iter().find(|h| h.kind == DeviceHostKind::Local).and_then(|h| h.tools.as_ref());
    let has_installed =
        local_tools.is_some_and(|lt| !lt.hub.installed_versions.is_empty() || !lt.agent.installed_versions.is_empty());
    let has_stale =
        local_tools.is_some_and(|lt| lt.hub.installed_versions.len() > 1 || lt.agent.installed_versions.len() > 1);
    let has_updates = !ui.updates.is_empty();

    if has_installed || has_updates {
        let mut tools_box = col().key("sim-helper-tools").gap(6.0);
        let disclosure_title = if has_updates { "Helper tools (update available)" } else { "Helper tools (current)" };
        tools_box = tools_box.child(text(disclosure_title).font(t.strong).color(p.text));

        if let Some(lt) = local_tools {
            tools_box = tools_box
                .child(text(format_tool_version_line("device-hub", &lt.hub)).font(t.small).color(p.text2))
                .child(text(format_tool_version_line("agent-device", &lt.agent)).font(t.small).color(p.text2));
        }

        for upd in &ui.updates {
            if upd.permission_granted {
                let tool = upd.tool.clone();
                tools_box = tools_box.child(
                    Button::<H>::new(
                        format!("sim-update-{tool}"),
                        format!("Update {} to {}", upd.tool, upd.target_version),
                    )
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .reduced(reduced)
                    .disabled(pending)
                    .on_press(move |h, tx| {
                        h.on_device_command(DevicesCommand::UpdateTool { host_id: None, tool: tool.clone() }, tx);
                    })
                    .build(&p, &t),
                );
            }
        }

        if has_stale {
            tools_box = tools_box.child(
                Button::<H>::new("sim-prune-helpers", "Prune stale helpers")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .reduced(reduced)
                    .disabled(pending)
                    .on_press(|h, tx| {
                        h.on_device_command(DevicesCommand::PruneHelpers { host_id: None }, tx);
                    })
                    .build(&p, &t),
            );
        }
        if has_installed {
            tools_box = tools_box.child(
                Button::<H>::new("sim-remove-helpers", "Remove helpers")
                    .variant(Variant::Destructive)
                    .size(Size::Small)
                    .reduced(reduced)
                    .disabled(pending)
                    .on_press(|h, tx| {
                        h.on_device_command(DevicesCommand::RemoveHelpers { host_id: None }, tx);
                    })
                    .build(&p, &t),
            );
        }

        root = root.child(tools_box);
    }

    root
}

struct StaticHost {
    ui: crate::DevicesUiState,
}

impl DevicesHost for StaticHost {
    fn device_state(&self) -> Option<&aiden_devices::shared::devices::DeviceServiceState> {
        None
    }
    fn devices_ui(&self) -> &crate::DevicesUiState {
        &self.ui
    }
    fn devices_ui_mut(&mut self) -> &mut crate::DevicesUiState {
        &mut self.ui
    }
    fn devices_kit(&self) -> (Pal, Type, bool) {
        let applied =
            aiden_theme::apply(&aiden_theme::AppearanceConfig::default(), aiden_theme::SystemAppearance::default());
        (Pal::new(&applied), Type::of(&applied), true)
    }
    fn on_device_command(&mut self, _command: DevicesCommand, _tx: &mut rune::Tx) {}
}

/// Renders the Settings → Simulators → SSH hosts section (static form used by component tests).
pub fn simulator_ssh_hosts_section(
    p: &Pal,
    t: &Type,
    streaming_enabled: bool,
    hosts: &[SshHostRowState],
    draft: Option<&SshDeviceHostDraft>,
    install_confirm_host: Option<&str>,
) -> El {
    let host = StaticHost { ui: crate::DevicesUiState::default() };
    render_ssh_hosts::<StaticHost>(Some(&host), p, t, streaming_enabled, hosts, draft, install_confirm_host)
}

/// Renders the Settings → Simulators → SSH hosts section wired to the desktop host.
pub fn simulator_ssh_hosts_section_with_host<H: DevicesHost>(
    host: &H,
    p: &Pal,
    t: &Type,
    streaming_enabled: bool,
    hosts: &[SshHostRowState],
    draft: Option<&SshDeviceHostDraft>,
    install_confirm_host: Option<&str>,
) -> El {
    render_ssh_hosts::<H>(Some(host), p, t, streaming_enabled, hosts, draft, install_confirm_host)
}

fn render_ssh_hosts<H: DevicesHost>(
    host: Option<&H>,
    p: &Pal,
    t: &Type,
    streaming_enabled: bool,
    hosts: &[SshHostRowState],
    draft: Option<&SshDeviceHostDraft>,
    install_confirm_host: Option<&str>,
) -> El {
    let mut root = col().key("simulator-ssh-hosts").gap(10.0);
    root = root.child(text("SSH hosts").role("heading").level(2).label("SSH hosts").font(t.heading2).color(p.text));
    if let Some(h) = host {
        let menu_for = h.devices_ui().ssh_editor.menu_for.clone();
        root = root.child(
            Button::<H>::new("ssh-add-host", "Add SSH host")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(move |s, _tx| {
                    let editor = &mut s.devices_ui_mut().ssh_editor;
                    editor.open = true;
                    editor.editing_id = None;
                    editor.name = rune::TextEdit::new("");
                    editor.target = rune::TextEdit::new("");
                    editor.identity_file = rune::TextEdit::new("");
                    editor.port = rune::TextEdit::new("");
                    editor.save_attempted = false;
                    editor.error = None;
                    editor.test_message = None;
                    editor.menu_for = None;
                })
                .build(p, t),
        );
        let _ = menu_for;
    }

    for h in hosts {
        let mut row_box = col().key(format!("ssh-host-{}", h.config.id)).gap(4.0);
        let status_label = match h.status {
            DeviceHostStatus::Ready => "Connected",
            DeviceHostStatus::Starting | DeviceHostStatus::Installing => "Connecting",
            DeviceHostStatus::Error => "Error",
            _ => "Not connected",
        };
        let destination = match h.config.port {
            Some(port) => format!("{}, port {port}", h.config.target),
            None => h.config.target.clone(),
        };
        row_box = row_box.child(
            row()
                .gap(8.0)
                .child(text(h.config.label.clone()).font(t.strong).color(p.text))
                .child(text(destination).font(t.small).color(p.text2))
                .child(text(status_label).font(t.small).color(p.text2)),
        );

        if let Some(msg) = &h.last_check_message {
            row_box = row_box.child(text(msg.clone()).font(t.small).color(p.text2));
        }
        if let Some(err) = &h.error {
            row_box = row_box.child(text(err.clone()).font(t.small).color(p.text));
        }
        if let Some(lt) = &h.tools {
            row_box = row_box
                .child(text(format_tool_version_line("device-hub", &lt.hub)).font(t.small).color(p.text2))
                .child(text(format_tool_version_line("agent-device", &lt.agent)).font(t.small).color(p.text2));
        }

        if h.maintenance.in_progress {
            let act = h.maintenance.active_action.clone().unwrap_or_else(|| "Updating…".to_owned());
            row_box = row_box.child(text(act).font(t.small).color(p.text2));
        }
        if let Some(err) = &h.maintenance.last_error {
            if host.is_some() {
                let host_id = h.config.id.clone();
                row_box = row_box.child(
                    row().gap(6.0).child(text(err.clone()).font(t.small).color(p.text)).child(
                        Button::<H>::new(format!("ssh-retry-{}", h.config.id), "Retry")
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .on_press(move |s, tx| {
                                s.on_device_command(DevicesCommand::StartHost { host_id: host_id.clone() }, tx);
                            })
                            .build(p, t),
                    ),
                );
            } else {
                row_box = row_box.child(
                    row().gap(6.0).child(text(err.clone()).font(t.small).color(p.text)).child(
                        Button::<()>::new(format!("ssh-retry-{}", h.config.id), "Retry")
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .build(p, t),
                    ),
                );
            }
        }

        for upd in &h.updates {
            if upd.permission_granted {
                if host.is_some() {
                    let host_id = h.config.id.clone();
                    let tool = upd.tool.clone();
                    row_box = row_box.child(
                        Button::<H>::new(
                            format!("ssh-upd-{}-{}", h.config.id, upd.tool),
                            format!("Update {} to {}", upd.tool, upd.target_version),
                        )
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .on_press(move |s, tx| {
                            s.on_device_command(
                                DevicesCommand::UpdateTool { host_id: Some(host_id.clone()), tool: tool.clone() },
                                tx,
                            );
                        })
                        .build(p, t),
                    );
                } else {
                    row_box = row_box.child(
                        Button::<()>::new(
                            format!("ssh-upd-{}-{}", h.config.id, upd.tool),
                            format!("Update {} to {}", upd.tool, upd.target_version),
                        )
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .build(p, t),
                    );
                }
            } else {
                row_box = row_box.child(
                    text(format!("Update available: {} {}", upd.tool, upd.target_version)).font(t.small).color(p.text2),
                );
            }
        }

        let action_label = match h.status {
            DeviceHostStatus::Ready | DeviceHostStatus::Starting | DeviceHostStatus::Installing => "Disconnect",
            _ => "Connect",
        };
        if let Some(host) = host {
            let host_id = h.config.id.clone();
            let label_for_more = h.config.label.clone();
            let id_edit = h.config.id.clone();
            let edit_config = h.config.clone();
            let id_rm = h.config.id.clone();
            let id_test = h.config.id.clone();
            let test_config = h.config.clone();
            let menu_open = host.devices_ui().ssh_editor.menu_for.as_deref() == Some(h.config.id.as_str());
            let mut actions = row()
                .key(format!("ssh-actions-{}", h.config.id))
                .gap(6.0)
                .child(
                    Button::<H>::new(format!("ssh-act-{}", h.config.id), format!("{action_label} {}", h.config.label))
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(!streaming_enabled && action_label == "Connect")
                        .on_press(move |s, tx| {
                            let visible = s
                                .device_state()
                                .and_then(|st| st.hosts.iter().find(|hh| hh.id == host_id))
                                .map_or(DeviceHostStatus::Stopped, |hh| hh.status);
                            let command = match visible {
                                DeviceHostStatus::Ready | DeviceHostStatus::Starting | DeviceHostStatus::Installing => {
                                    DevicesCommand::DisconnectSshHost { host_id: host_id.clone() }
                                }
                                _ => DevicesCommand::ConnectSshHost { host_id: host_id.clone() },
                            };
                            s.on_device_command(command, tx);
                        })
                        .build(p, t),
                )
                .child(
                    Button::<H>::new(format!("ssh-test-{}", h.config.id), "Test")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press(move |s, tx| {
                            let draft = aiden_devices::shared::device_ssh_hosts::ssh_device_host_draft(&test_config);
                            s.on_device_command(DevicesCommand::TestSshHost { draft }, tx);
                        })
                        .build(p, t),
                )
                .child(
                    Button::<H>::new(format!("ssh-edit-{}", h.config.id), "Edit")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press(move |s, _tx| {
                            let editor = &mut s.devices_ui_mut().ssh_editor;
                            editor.open = true;
                            editor.editing_id = Some(id_edit.clone());
                            editor.name = rune::TextEdit::new(edit_config.label.clone());
                            editor.target = rune::TextEdit::new(edit_config.target.clone());
                            editor.identity_file =
                                rune::TextEdit::new(edit_config.identity_file.clone().unwrap_or_default());
                            editor.port =
                                rune::TextEdit::new(edit_config.port.map(|p| p.to_string()).unwrap_or_default());
                            editor.save_attempted = false;
                            editor.error = None;
                            editor.test_message = None;
                            editor.menu_for = None;
                        })
                        .build(p, t),
                )
                .child(
                    Button::<H>::new(format!("ssh-more-{}", h.config.id), format!("More for {label_for_more}"))
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press({
                            let id_rm = id_rm.clone();
                            move |s, _tx| {
                                let editor = &mut s.devices_ui_mut().ssh_editor;
                                editor.menu_for = if editor.menu_for.as_deref() == Some(id_rm.as_str()) {
                                    None
                                } else {
                                    Some(id_rm.clone())
                                };
                            }
                        })
                        .build(p, t),
                );
            if menu_open {
                actions = actions.child(
                    rune::el()
                        .key(format!("ssh-remove-{}", h.config.id))
                        .role("menuitem")
                        .label("Remove…")
                        .focusable(true)
                        .px(8.0)
                        .py(4.0)
                        .child(text("Remove…").font(t.small).color(p.text))
                        .on_press_tx({
                            let id_rm = id_rm.clone();
                            move |s: &mut H, _tx| {
                                s.devices_ui_mut().ssh_editor.remove_confirm = Some(id_rm.clone());
                                s.devices_ui_mut().ssh_editor.menu_for = None;
                            }
                        }),
                );
            }
            let _ = id_test;
            row_box = row_box.child(actions);
        } else {
            row_box = row_box.child(
                row()
                    .gap(6.0)
                    .child(
                        Button::<()>::new(
                            format!("ssh-act-{}", h.config.id),
                            format!("{action_label} {}", h.config.label),
                        )
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(!streaming_enabled && action_label == "Connect")
                        .build(p, t),
                    )
                    .child(
                        Button::<()>::new(format!("ssh-test-{}", h.config.id), "Test")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .build(p, t),
                    )
                    .child(
                        Button::<()>::new(format!("ssh-edit-{}", h.config.id), "Edit")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .build(p, t),
                    )
                    .child(
                        Button::<()>::new(format!("ssh-rm-{}", h.config.id), "Remove")
                            .variant(Variant::Destructive)
                            .size(Size::Small)
                            .build(p, t),
                    ),
            );
        }

        root = root.child(row_box);
    }

    if let Some(d) = draft {
        let res = validate_ssh_device_host_draft(d);
        let mut editor = col().key("ssh-host-editor").gap(4.0);
        editor = editor.child(text("Host editor").font(t.strong).color(p.text));
        let has_err = if let Err(errs) = &res {
            for (field, msg) in [
                ("label", errs.label.as_deref()),
                ("target", errs.target.as_deref()),
                ("identityFile", errs.identity_file.as_deref()),
                ("port", errs.port.as_deref()),
            ] {
                if let Some(m) = msg {
                    editor = editor.child(text(format!("{field}: {m}")).font(t.small).color(p.text));
                }
            }
            true
        } else {
            false
        };
        editor = editor.child(
            Button::<()>::new("ssh-editor-test", "Test connection")
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(has_err)
                .build(p, t),
        );
        root = root.child(editor);
    }

    if let Some(dest) = install_confirm_host {
        root = root.child(
            col()
                .key("ssh-install-confirm")
                .gap(4.0)
                .child(
                    text(format!("Install device-hub on {dest}? Requires Node.js 20+ and npm on the remote host."))
                        .font(t.small)
                        .color(p.text),
                )
                .child(
                    Button::<()>::new("ssh-install-ok", "Install & connect")
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .build(p, t),
                ),
        );
    }

    root
}

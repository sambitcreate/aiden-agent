//! Settings → Simulators & SSH hosts (`renderer/components/settings/simulator-{settings,ssh-hosts}.tsx`,
//! `device-workspace-settings.tsx`).

use std::rc::Rc;

use aiden_devices::shared::device_ssh_hosts::{
    DeviceHostCheck, DeviceToolVersion, DeviceToolVersions, SshDeviceHostConfig, SshDeviceHostDraft,
    describe_device_host_check, previous_tool_version, ssh_device_host_draft, tool_missing, tool_needs_update,
    validate_ssh_device_host_draft,
};
use aiden_devices::shared::devices::{
    DEVICE_SETUP_NOTICE, DeviceHostInfo, DeviceHostStatus, DeviceServiceState, LOCAL_DEVICE_HOST_ID,
};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::Handler;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, input_described};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, MenuEntry, MenuHandlers, MenuItem, alert_dialog,
    dialog_footer, info_hint, menu, menu_trigger,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set, field_with, settings_disclosure};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, TextEdit, Tx, col, icon, row, text};

use crate::controls::tx_switch;
use crate::features::{alert_note, note, status_note};
use crate::host::{DevicesCommand, DevicesHost, HostMaintenanceUi, SettingsConfirm, ToolUpdateNotice};
use crate::host_diagnostics::{
    DEVICE_TOOL_LABEL_AGENT, DEVICE_TOOL_LABEL_HUB, device_host_updates, host_status_text, hosts_needing_attention,
    tool_version_summary,
};

/// The description of the SSH host dialog (`simulator-ssh-hosts.tsx:400`).
pub const SSH_HOST_DIALOG_DESCRIPTION: &str = "Uses system ssh with BatchMode (key must be in ssh-agent or SSH config). Targets pointing to this Mac are skipped.";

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

/// Install copy names exactly what runs on the host and what it needs there (`sshInstallDescription`).
pub fn ssh_install_description(host: &SshDeviceHostConfig, tool: &str, agent_access: bool) -> String {
    let tools = if tool == "agent" {
        "agent-device"
    } else if agent_access {
        "expo-device-hub and agent-device"
    } else {
        "expo-device-hub"
    };
    format!(
        "Aiden connects to {} over SSH and runs npm there to install the pinned {tools} into ~/.aiden/devices. \
         The host needs Node.js 22 or newer and npm. Later Aiden releases update these helpers when you connect, \
         never in the background. Nothing about your chats is sent.",
        host.target
    )
}

/// `statusLabel`.
fn status_label(state: &DeviceServiceState) -> &str {
    if let Some(reason) = &state.unavailable_reason {
        return reason;
    }
    match state.host_status {
        DeviceHostStatus::Ready => "Running",
        DeviceHostStatus::Installing => "Installing helpers…",
        DeviceHostStatus::Starting => "Starting…",
        DeviceHostStatus::Stopped => "Set up. Starts when you open the Simulator tab.",
        DeviceHostStatus::Error => "The device hub stopped unexpectedly.",
        DeviceHostStatus::Unavailable => "Unavailable on this Mac.",
        DeviceHostStatus::Disabled => "Turned off for this build.",
        DeviceHostStatus::NeedsConsent => "Not set up.",
    }
}

/// The page's look, shared by its rows.
struct Look {
    p: Pal,
    t: Type,
    reduced: bool,
    /// A change is running, so every control waits.
    busy: bool,
}

impl Look {
    fn of<H: DevicesHost>(host: &H) -> Self {
        let (p, t, reduced) = host.devices_kit();
        Self { p, t, reduced, busy: host.devices_ui().maintenance.in_progress }
    }

    fn field_set(&self, key: &str, title: &str, rows: Vec<El>) -> El {
        field_set(key, title, None, rows, Chrome::Settings, &self.p, &self.t)
    }

    fn field(&self, key: &str, label: &str, description: &str, control: El) -> El {
        field(key, label, Some(description), control, FieldLayout::Trailing, Chrome::Settings, &self.p, &self.t)
    }

    /// A field without a switch: its control ends the right half (`.settings-field-horizontal`).
    fn half_field(&self, key: &str, label: &str, description: &str, control: El) -> El {
        let control = row().justify_end().child(control);
        field(key, label, Some(description), control, FieldLayout::Split, Chrome::Settings, &self.p, &self.t)
    }

    fn button<H: DevicesHost>(&self, key: impl Into<String>, label: &str) -> Button<H> {
        Button::<H>::new(key.into(), label).variant(Variant::Transparent).size(Size::Small).reduced(self.reduced)
    }
}

/// One permission switch (`CONSENT_ROWS`).
struct ConsentRow {
    key: &'static str,
    switch_key: &'static str,
    label: &'static str,
    description: &'static str,
    granted: bool,
    command: fn(bool) -> DevicesCommand,
    /// What turning it on asks first: anything that downloads from npm. Sharing and every revoke do not.
    confirm: Option<SettingsConfirm>,
}

fn permissions<H: DevicesHost>(host: &H, state: &DeviceServiceState, look: &Look) -> El {
    let consent = &state.consent;
    let rows = [
        ConsentRow {
            key: "sim-settings-permission-streaming",
            switch_key: "sim-settings-streaming",
            label: "Simulator streaming",
            description: "Run the pinned device hub on this Mac so you can view and control iOS Simulators in the Environment panel.",
            granted: consent.streaming,
            command: |enabled| DevicesCommand::SetEnabled { enabled },
            confirm: Some(SettingsConfirm::Streaming),
        },
        ConsentRow {
            key: "sim-settings-permission-agent",
            switch_key: "sim-settings-agent-access",
            label: "Agent access",
            description: "In chats, Aiden can open a simulator and tap, type, and install apps with agent-device while you watch.",
            granted: consent.agent_access,
            command: |enabled| DevicesCommand::SetAgentAccess { enabled },
            confirm: Some(SettingsConfirm::AgentAccess),
        },
        ConsentRow {
            key: "sim-settings-permission-peer",
            switch_key: "sim-settings-share",
            label: "Share with paired Macs",
            description: "Paired Macs that you granted simulator control can view and drive this Mac’s simulators. Nothing is shared until you turn this on.",
            granted: consent.peer_sharing,
            command: |enabled| DevicesCommand::SetShareWithPairedHosts { enabled },
            confirm: None,
        },
        ConsentRow {
            key: "sim-settings-permission-mobile",
            switch_key: "sim-settings-mobile-sharing",
            label: "Share with Aiden On The Go",
            description: "Your paired iPhone and Android phones can watch, tap, and shut down this Mac’s simulators. They can’t change simulator settings. Turning this off disconnects them.",
            granted: consent.mobile_sharing,
            command: |enabled| DevicesCommand::SetMobileSharing { enabled },
            confirm: None,
        },
    ];
    let mut fields: Vec<El> = rows
        .into_iter()
        .map(|consent_row| {
            let ConsentRow { key, switch_key, label, description, granted, command, confirm } = consent_row;
            let needs_streaming = switch_key != "sim-settings-streaming" && !consent.streaming;
            let disabled =
                look.busy || state.host_status == DeviceHostStatus::Disabled || (needs_streaming && !granted);
            let toggle = move |h: &mut H, tx: &mut Tx| match confirm.filter(|_| !granted) {
                Some(confirm) => h.devices_ui_mut().settings_confirm = Some(confirm),
                None => h.on_device_command(command(!granted), tx),
            };
            let control = tx_switch::<H>(switch_key, label, (granted, disabled), toggle, &look.p);
            if needs_streaming {
                let description = format!("{description} Requires simulator streaming.");
                return look.field(key, label, &description, control);
            }
            look.field(key, label, description, control)
        })
        .collect();
    fields.push(
        look.half_field(
            "sim-settings-status",
            "Status",
            "Checked when this page opens. Aiden never polls in the background.",
            text(status_label(state).to_owned())
                .role("status")
                .label(status_label(state).to_owned())
                .font(look.t.small)
                .color(look.p.text2),
        ),
    );
    if !hosts_needing_attention(&state.hosts).is_empty()
        && let Some(updates) = device_host_updates(host, &state.hosts)
    {
        fields.push(field(
            "sim-settings-updates",
            "Updates",
            None,
            updates,
            FieldLayout::Vertical,
            Chrome::Settings,
            &look.p,
            &look.t,
        ));
    }
    look.field_set("sim-settings-permissions", "Permissions", fields)
}

/// One pinned helper as Settings shows it.
struct Helper<'a> {
    id: &'static str,
    name: &'static str,
    pinned: &'a str,
    versions: Option<&'a DeviceToolVersion>,
    permitted: bool,
}

impl Helper<'_> {
    fn installed(&self) -> &[String] {
        self.versions.map_or(&[], |versions| &versions.installed_versions)
    }

    fn current(&self) -> bool {
        self.installed().iter().any(|version| version == self.pinned)
    }

    fn stale(&self) -> bool {
        self.installed().iter().any(|version| version != self.pinned)
    }

    /// The installed version an update would replace, if the pinned one is missing.
    fn update_from(&self) -> Option<String> {
        self.versions.filter(|versions| tool_needs_update(Some(versions))).and_then(previous_tool_version)
    }
}

fn helpers(state: &DeviceServiceState) -> [Helper<'_>; 2] {
    let tools = state.hosts.iter().find(|h| h.id == LOCAL_DEVICE_HOST_ID).and_then(|h| h.tools.as_ref());
    let (hub, agent) = (tools.map(|tools| &tools.hub), tools.map(|tools| &tools.agent));
    [
        Helper {
            id: "hub",
            name: "expo-device-hub",
            pinned: hub.map_or(state.tool_versions.hub.as_str(), |tool| tool.required_version.as_str()),
            versions: hub,
            permitted: state.consent.streaming,
        },
        Helper {
            id: "agent",
            name: "agent-device",
            pinned: agent.map_or(state.tool_versions.agent.as_str(), |tool| tool.required_version.as_str()),
            versions: agent,
            permitted: state.consent.agent_access,
        },
    ]
}

/// `helperToolsSummary`.
fn helper_tools_summary(helpers: &[Helper<'_>]) -> String {
    if helpers.iter().all(|helper| helper.versions.is_none()) {
        return "Pinned helper packages".to_owned();
    }
    let total = helpers.len();
    let installed = helpers.iter().filter(|helper| helper.current()).count();
    if installed == 0 {
        let older = helpers.iter().any(Helper::stale);
        return if older { "Older versions installed" } else { "No pinned packages installed" }.to_owned();
    }
    if installed == total {
        return format!("{total} pinned packages installed");
    }
    format!("{installed} of {total} pinned packages installed")
}

fn helper_field<H: DevicesHost>(helper: &Helper<'_>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let Helper { id, name, pinned, versions, permitted } = *helper;
    let update = helper.update_from();
    let mut notes = Vec::new();
    if let Some(running) = versions.and_then(|versions| versions.running_version.as_deref()) {
        notes.push(format!("Running {running}."));
    }
    if let Some(previous) = &update {
        let now = if permitted { ", or update now" } else { "" };
        notes.push(format!("{pinned} replaces {previous} the next time the helpers start{now}."));
    }
    let others: Vec<&str> = helper.installed().iter().map(String::as_str).filter(|v| *v != pinned).collect();
    if !others.is_empty() {
        notes.push(format!("Older versions on disk: {}", others.join(", ")));
    } else if helper.current() {
        notes.push("Installed from npm into Aiden’s app data.".to_owned());
    } else if update.is_none() {
        notes.push("Downloaded from npm only after you allow it.".to_owned());
    }
    let (badge_label, tone) = if helper.current() {
        ("Installed", BadgeColor::Green)
    } else if update.is_some() {
        ("Update available", BadgeColor::Warning)
    } else {
        ("Not installed", BadgeColor::Gray)
    };
    let mut control = row()
        .gap(8.0)
        .items_center()
        .child(badge(format!("Pinned {pinned}"), BadgeColor::Gray, false, p, t))
        .child(badge(badge_label, tone, false, p, t));
    if update.is_some() && permitted {
        control = control.child(
            look.button::<H>(format!("sim-update-{id}"), "Update")
                .aria_label(format!("Update {name} to {pinned}"))
                .variant(Variant::Filled)
                .disabled(look.busy)
                .on_press(move |h, tx| {
                    h.on_device_command(DevicesCommand::UpdateTool { host_id: None, tool: id.to_owned() }, tx);
                })
                .build(p, t),
        );
    }
    look.half_field(&format!("sim-tool-{id}"), name, &notes.join(" "), control)
}

fn helper_tools<H: DevicesHost>(host: &H, helpers: &[Helper<'_>], look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let update_available = helpers.iter().any(|helper| helper.update_from().is_some());
    let summary = helper_tools_summary(helpers);
    let badge = if update_available {
        Some(("Update available", BadgeColor::Warning))
    } else if helpers.iter().all(Helper::current) {
        Some(("Up to date", BadgeColor::Green))
    } else {
        None
    };
    let open = host.devices_ui().helper_tools_open.unwrap_or(update_available);
    let mut body = col().key("sim-helper-tools").w_full();
    for helper in helpers {
        body = body.child(helper_field::<H>(helper, look));
    }
    let stale = helpers.iter().any(Helper::stale);
    body = body
        .child(look.half_field(
            "sim-check-versions-field",
            "Check device tool versions",
            "Reads the versions installed and running on this Mac and on your SSH hosts. Nothing is installed or changed.",
            look.button::<H>("sim-check-versions", "Check versions")
                .disabled(look.busy)
                .on_press(|h, tx| h.on_device_command(DevicesCommand::InspectTools, tx))
                .build(p, t),
        ))
        .child(look.half_field(
            "sim-prune-field",
            "Prune old versions",
            "Delete helper versions Aiden no longer uses. The pinned versions stay.",
            look.button::<H>("sim-prune-helpers", "Prune")
                .disabled(look.busy || !stale)
                .on_press(|h, tx| h.on_device_command(DevicesCommand::PruneHelpers { host_id: None }, tx))
                .build(p, t),
        ));
    settings_disclosure::<H>(
        "sim-helper-tools-summary",
        "Helper tools",
        Some(&summary),
        badge,
        open,
        body,
        move |h| h.devices_ui_mut().helper_tools_open = Some(!open),
        Chrome::Settings,
        p,
        t,
    )
}

/// What a confirmation says, and the command it runs.
struct Confirm<'a> {
    key: &'a str,
    title: &'a str,
    description: &'a str,
    confirm_label: &'a str,
    destructive: bool,
}

fn confirm_dialog<H: DevicesHost>(
    host: &H,
    look: &Look,
    confirm: &Confirm<'_>,
    opener: Option<String>,
    cancel: fn(&mut H),
    run: Handler<H>,
) -> El {
    let mut state = DialogState::new();
    state.open = true;
    state.opener = opener;
    let footer = dialog_footer::<H>(
        DialogActions {
            key: confirm.key,
            cancel_label: None,
            confirm_label: Some(confirm.confirm_label),
            confirm_hidden: false,
            confirm_disabled: look.busy,
            confirm_destructive: confirm.destructive,
            on_cancel: Box::new(move |h, _tx| cancel(h)),
            on_confirm: Box::new(move |h, tx| {
                cancel(h);
                run(h, tx);
            }),
        },
        &state,
        &look.p,
        &look.t,
    );
    alert_dialog::<H>(
        AlertFrame {
            key: confirm.key,
            title: confirm.title,
            description: Some(confirm.description),
            layer: DialogLayer::Modal,
            viewport: host.devices_viewport(),
        },
        &state,
        None,
        footer,
        move |h, _tx| cancel(h),
        &Motion::new(look.reduced),
        &look.p,
        &look.t,
    )
}

/// The dialog before a permission that downloads helpers, or before removing them.
fn settings_confirm<H: DevicesHost>(host: &H, confirm: SettingsConfirm, look: &Look) -> El {
    let (copy, command) = match confirm {
        SettingsConfirm::Streaming => (
            Confirm {
                key: "sim-confirm-streaming",
                title: "Set up simulator streaming?",
                description: DEVICE_SETUP_NOTICE,
                confirm_label: "Download and set up",
                destructive: false,
            },
            DevicesCommand::SetEnabled { enabled: true },
        ),
        SettingsConfirm::AgentAccess => (
            Confirm {
                key: "sim-confirm-agent",
                title: "Allow agent access to simulators?",
                description: "Aiden downloads the pinned agent-device helper from npm into its app data. Chats can then drive a simulator on this Mac while you watch. You can turn this off at any time.",
                confirm_label: "Download and allow",
                destructive: false,
            },
            DevicesCommand::SetAgentAccess { enabled: true },
        ),
        SettingsConfirm::Remove => (
            Confirm {
                key: "sim-confirm-remove",
                title: "Remove simulator tools?",
                description: "Turns off streaming, agent access, and sharing, and deletes helpers and screenshots. Simulators and apps stay.",
                confirm_label: "Remove tools",
                destructive: true,
            },
            DevicesCommand::RemoveHelpers { host_id: None },
        ),
    };
    let opener = match confirm {
        SettingsConfirm::Streaming => "sim-settings-streaming",
        SettingsConfirm::AgentAccess => "sim-settings-agent-access",
        SettingsConfirm::Remove => "sim-remove-helpers",
    };
    let run: Handler<H> = Box::new(move |h, tx| h.on_device_command(command.clone(), tx));
    confirm_dialog(host, look, &copy, Some(opener.to_owned()), |h| h.devices_ui_mut().settings_confirm = None, run)
}

/// The window-level dialogs for Settings → Simulator: a permission/remove confirmation and an SSH
/// host's Install confirmation, for the app to mount above the Settings page (as it mounts the SSH
/// host editor and Remove dialogs). Nothing is drawn inside the scrolling page, which would place
/// and clip the modal against the page instead of the window.
pub fn simulator_dialogs<H: DevicesHost>(host: &H) -> Vec<El> {
    let ui = host.devices_ui();
    if ui.settings_confirm.is_none() && ui.ssh_editor.install_confirm.is_none() {
        return Vec::new();
    }
    let look = Look::of(host);
    let mut out = Vec::new();
    if let Some(confirm) = ui.settings_confirm {
        out.push(settings_confirm(host, confirm, &look));
    }
    let pending = ui.ssh_editor.install_confirm.as_deref();
    let target = pending.and_then(|id| {
        let state = host.device_state()?;
        let config = state.ssh_hosts.as_ref()?.iter().find(|config| config.id == id)?.clone();
        let status =
            state.hosts.iter().find(|info| info.id == config.id).map_or(DeviceHostStatus::Stopped, |info| info.status);
        Some((config, status, state.consent.agent_access))
    });
    if let Some((config, status, agent_access)) = target {
        out.push(install_confirm(host, &config, status, agent_access, &look));
    }
    out
}

/// Renders Settings → Simulators.
pub fn simulator_settings<H: DevicesHost>(host: &H, has_devices_capability: bool) -> El {
    simulator_settings_around(host, has_devices_capability, None)
}

/// [`simulator_settings`] with the app's own SSH hosts section `hosts` in its place, before Workspace.
pub fn simulator_settings_around<H: DevicesHost>(host: &H, has_devices_capability: bool, hosts: Option<El>) -> El {
    let page = col()
        .key("simulator-settings-page")
        .w_full()
        .child(device_service_settings(host, has_devices_capability))
        .children(hosts);
    if simulator_settings_visible(has_devices_capability) { page.child(workspace_settings(host)) } else { page }
}

/// Permissions, helper tools and their removal.
fn device_service_settings<H: DevicesHost>(host: &H, has_devices_capability: bool) -> El {
    let look = Look::of(host);
    let (p, t) = (&look.p, &look.t);
    if !simulator_settings_visible(has_devices_capability) {
        let copy = note("Simulator devices are not available in this build.", p, t).px(16.0).py(12.0);
        return look.field_set("simulator-settings-unavailable", "Permissions", vec![copy]);
    }
    let ui = host.devices_ui();
    let Some(state) = host.device_state() else {
        let copy = match &ui.load_error {
            Some(error) => alert_note("sim-settings-load-error", error.clone(), p, t),
            None => status_note("sim-settings-reading", "Reading simulator settings…", p, t),
        };
        return look.field_set("simulator-settings-loading", "Permissions", vec![copy.px(16.0).py(12.0)]);
    };
    let helpers = helpers(state);
    let any_installed = helpers.iter().any(|helper| !helper.installed().is_empty());
    let consent = &state.consent;
    let any_granted = consent.streaming || consent.agent_access || consent.peer_sharing || consent.mobile_sharing;
    // Removing the helpers is destructive, so it never hides inside the disclosure.
    let remove = look.field_set(
        "sim-remove-section",
        "",
        vec![
            look.half_field(
                "sim-remove-field",
                "Remove installed tools",
                "Turn every simulator permission off, stop the helpers, and delete their files and screenshots.",
                look.button::<H>("sim-remove-helpers", "Remove…")
                    .variant(Variant::Destructive)
                    .disabled(look.busy || (!any_installed && !any_granted))
                    .on_press(|h, _tx| h.devices_ui_mut().settings_confirm = Some(SettingsConfirm::Remove))
                    .build(p, t),
            ),
        ],
    );
    let mut root = col()
        .key("simulator-settings")
        .w_full()
        .child(permissions(host, state, &look))
        .child(helper_tools(host, &helpers, &look))
        .child(remove);
    if let Some(error) = &ui.maintenance.last_error {
        root = root.child(alert_note("sim-settings-error", error.clone(), p, t).px(16.0));
    }
    root
}

/// The badge beside a host (`statusBadge`).
fn status_badge(info: Option<&DeviceHostInfo>) -> (&'static str, BadgeColor) {
    match info.map(|info| info.status) {
        Some(DeviceHostStatus::Ready) => ("Connected", BadgeColor::Green),
        Some(DeviceHostStatus::Installing) => ("Installing", BadgeColor::Blue),
        Some(DeviceHostStatus::Starting) => ("Connecting", BadgeColor::Blue),
        Some(DeviceHostStatus::NeedsConsent) => ("Needs install", BadgeColor::Warning),
        Some(DeviceHostStatus::Error) => ("Failed", BadgeColor::Red),
        Some(DeviceHostStatus::Unavailable) => ("Unavailable", BadgeColor::Gray),
        _ => ("Not connected", BadgeColor::Gray),
    }
}

fn open_editor<H: DevicesHost>(host: &mut H, config: Option<&SshDeviceHostConfig>) {
    let draft = config.map(ssh_device_host_draft);
    let field = |read: fn(&SshDeviceHostDraft) -> &String| {
        TextEdit::new(draft.as_ref().map(|draft| read(draft).clone()).unwrap_or_default())
    };
    let editor = &mut host.devices_ui_mut().ssh_editor;
    editor.name = field(|draft| &draft.label);
    editor.target = field(|draft| &draft.target);
    editor.identity_file = field(|draft| &draft.identity_file);
    editor.port = field(|draft| &draft.port);
    editor.editing_id = config.map(|config| config.id.clone());
    editor.open = true;
    editor.save_attempted = false;
    editor.error = None;
    editor.test_message = None;
    editor.menu_for = None;
}

/// The Workspace section, last on the page: how devices appear around the chat
/// (`DeviceWorkspaceSettingsView`). It needs no device service.
fn workspace_settings<H: DevicesHost>(host: &H) -> El {
    let look = Look::of(host);
    let p = &look.p;
    let ui = host.devices_ui();
    look.field_set(
        "sim-settings-workspace",
        "Workspace",
        vec![look.field(
            "sim-settings-auto-float-field",
            "Auto-show floating device",
            "Show chat simulators in a floating player. Turn off to open them in the Environment tab instead.",
            {
                let on = ui.auto_show_floating;
                tx_switch::<H>(
                    "sim-settings-auto-float",
                    "Auto-show floating device",
                    (on, false),
                    move |h, tx| h.on_device_command(DevicesCommand::SetAutoShowFloating { enabled: !on }, tx),
                    p,
                )
            },
        )],
    )
}

/// Renders the Settings → Simulators → SSH hosts section. The host app owns the add and edit dialog
/// (`draft` while it is open), the Remove confirmation, and the Install confirmation (see
/// [`simulator_dialogs`]); `_install_confirm_host` is kept for source compatibility.
pub fn simulator_ssh_hosts_section_with_host<H: DevicesHost>(
    host: &H,
    _p: &Pal,
    _t: &Type,
    streaming_enabled: bool,
    hosts: &[SshHostRowState],
    draft: Option<&SshDeviceHostDraft>,
    _install_confirm_host: Option<&str>,
) -> El {
    let look = Look::of(host);
    let (p, t) = (&look.p, &look.t);
    let state = host.device_state();
    let blocked = look.busy || state.is_some_and(|state| state.host_status == DeviceHostStatus::Disabled);
    let add = look
        .button::<H>("ssh-add-host", "Add SSH host")
        .variant(Variant::Muted)
        .icon(&lucide::PLUS)
        .disabled(blocked)
        .on_press(|h, _tx| open_editor(h, None));
    let mut rows = vec![field_with(
        "ssh-hosts-intro",
        "Simulators on other Macs",
        Some(info_hint(
            "ssh-hosts-hint",
            ("SSH hosts", "Requires Xcode, Node.js 22+, and npm on the remote Mac. Uses your SSH keys and config."),
            &host.devices_ui().open_hint,
            |h: &mut H| &mut h.devices_ui_mut().open_hint,
            &Motion::new(look.reduced),
            p,
            t,
        )),
        Some("Reach a Mac over SSH. Aiden never stores passwords and connects only when you ask."),
        row().justify_end().child(add.build(p, t)),
        FieldLayout::Split,
        Chrome::Settings,
        p,
        t,
    )];
    let agent_access = state.is_some_and(|state| state.consent.agent_access);
    for entry in hosts {
        let info = state.and_then(|state| state.hosts.iter().find(|info| info.id == entry.config.id));
        rows.push(ssh_host_row(host, entry, info, (streaming_enabled, agent_access), &look));
    }
    let tested = host.devices_ui().ssh_editor.test_message.as_ref().filter(|_| draft.is_none());
    if let Some(message) = tested {
        rows.push(status_note("ssh-test-result", message.clone(), p, t).px(16.0).py(12.0));
    }
    look.field_set("simulator-ssh-hosts", "SSH hosts", rows)
}

/// One editor field: its key, label, value, where edits go, placeholder, hint, and problem.
type EditorField<'a, H> =
    (&'a str, &'a str, &'a TextEdit, fn(&mut H) -> &mut TextEdit, &'a str, &'a str, Option<String>);

/// The add and edit dialog's fields, each problem beside its input, and Test connection
/// (`SshHostEditorForm`). It reads and writes `DevicesUiState::ssh_editor`.
pub fn ssh_host_editor_form<H: DevicesHost>(host: &H) -> El {
    let look = Look::of(host);
    let (p, t) = (&look.p, &look.t);
    let editor = &host.devices_ui().ssh_editor;
    let result = validate_ssh_device_host_draft(&editor.draft());
    let problems = result.as_ref().err().cloned().unwrap_or_default();
    let red = p.status(Tone::Red).ink;
    let rows: [EditorField<'_, H>; 4] = [
        (
            "ssh-editor-name",
            "Name",
            &editor.name,
            |h| &mut h.devices_ui_mut().ssh_editor.name,
            "Mac mini",
            "Shown in the Simulator tab.",
            problems.label,
        ),
        (
            "ssh-editor-target",
            "SSH target",
            &editor.target,
            |h| &mut h.devices_ui_mut().ssh_editor.target,
            "user@host or an SSH config alias",
            "",
            problems.target,
        ),
        (
            "ssh-editor-identity",
            "Identity file",
            &editor.identity_file,
            |h| &mut h.devices_ui_mut().ssh_editor.identity_file,
            "Optional, e.g. ~/.ssh/id_ed25519",
            "Leave empty to use your SSH config.",
            problems.identity_file,
        ),
        ("ssh-editor-port", "Port", &editor.port, |h| &mut h.devices_ui_mut().ssh_editor.port, "22", "", problems.port),
    ];
    let mut form = col().key("ssh-editor-form").w_full().gap(12.0);
    for (key, label, edit, access, placeholder, hint, problem) in rows {
        // An untouched empty field stays quiet until a save attempt.
        let problem = problem.filter(|_| editor.save_attempted || !edit.text.trim().is_empty());
        let unfocused = Focus::<H> { focused: false, set: |_, _| {} };
        let flags = (problem.is_some(), look.busy || editor.saving);
        let said = format!("{key}-{}", if problem.is_none() && !hint.is_empty() { "hint" } else { "error" });
        let control = input_described::<H>(&said, key, label, edit, access, placeholder, flags, unfocused, None, p, t);
        let mut field = col()
            .w_full()
            .gap(4.0)
            .child(text(label.to_owned()).font(t.small_strong_plain).color(p.text))
            .child(control);
        if let Some(problem) = problem {
            field = field.child(note(problem, p, t).key(format!("{key}-error")).color(red));
        } else if !hint.is_empty() {
            field = field.child(note(hint, p, t).key(format!("{key}-hint")));
        }
        form = form.child(field);
    }
    let check = editor.checks.get(editor.editing_id.as_deref().unwrap_or_default());
    let said = check
        .map_or_else(|| "Check access before saving. Nothing is installed.".to_owned(), describe_device_host_check);
    let said = status_note("ssh-editor-check", said, p, t).min_w(0.0);
    let failed = matches!(check, Some(DeviceHostCheck::Failed { .. }));
    let checking = matches!(check, Some(DeviceHostCheck::Pending));
    let test = look
        .button::<H>("ssh-editor-test", "Test connection")
        .variant(Variant::Muted)
        .disabled(look.busy || checking || result.is_err())
        .on_press(|h, tx| {
            let draft = h.devices_ui().ssh_editor.draft();
            h.on_device_command(DevicesCommand::TestSshHost { draft }, tx);
        });
    form = form.child(
        row()
            .w_full()
            .gap(12.0)
            .px(12.0)
            .py(8.0)
            .items_center()
            .radius(RADII.control)
            .fill(p.control)
            .child(if failed { said.color(red) } else { said })
            .child(test.build(p, t)),
    );
    if let Some(error) = &editor.error {
        form = form.child(alert_note("ssh-editor-error", error.clone(), p, t));
    }
    form
}

fn install_confirm<H: DevicesHost>(
    host: &H,
    config: &SshDeviceHostConfig,
    status: DeviceHostStatus,
    agent_access: bool,
    look: &Look,
) -> El {
    let hub = status == DeviceHostStatus::NeedsConsent;
    let tool = if hub { "hub" } else { "agent" };
    let title = if hub {
        format!("Install simulator helpers on {}?", config.label)
    } else {
        format!("Install agent tools on {}?", config.label)
    };
    let copy = Confirm {
        key: "ssh-install-confirm",
        title: &title,
        description: &ssh_install_description(config, tool, agent_access),
        confirm_label: "Install",
        destructive: false,
    };
    let host_id = config.id.clone();
    let opener = format!("ssh-act-{}", config.id);
    let run: Handler<H> = Box::new(move |h, tx| {
        let install = |tool: &str| DevicesCommand::UpdateTool { host_id: Some(host_id.clone()), tool: tool.to_owned() };
        h.on_device_command(install(tool), tx);
        if hub && agent_access {
            h.on_device_command(install("agent"), tx);
        }
    });
    confirm_dialog(host, look, &copy, Some(opener), |h| h.devices_ui_mut().ssh_editor.install_confirm = None, run)
}

fn ssh_host_row<H: DevicesHost>(
    host: &H,
    entry: &SshHostRowState,
    info: Option<&DeviceHostInfo>,
    (streaming, agent_access): (bool, bool),
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let config = &entry.config;
    let failed = info.is_some_and(|info| info.status == DeviceHostStatus::Error);
    let destination = match config.port {
        Some(port) => format!("{}, port {port}", config.target),
        None => config.target.clone(),
    };
    let mut status = info.map_or_else(|| "Not connected.".to_owned(), host_status_text);
    if !streaming {
        status.push_str(" Turn on simulator streaming to connect.");
    }
    let red = p.status(Tone::Red).ink;
    let mut copy = col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(config.label.clone()).font(t.small_strong).color(p.text).truncate())
        .child(text(destination).font(t.code).color(p.text2))
        .child(status_note(&format!("ssh-status-{}", config.id), status, p, t).color(if failed {
            red
        } else {
            p.text2
        }));
    let tools = info.and_then(|info| info.tools.as_ref()).or(entry.tools.as_ref());
    for (label, tool) in [
        (DEVICE_TOOL_LABEL_HUB, tools.map(|tools| &tools.hub)),
        (DEVICE_TOOL_LABEL_AGENT, tools.map(|tools| &tools.agent)),
    ] {
        copy = copy.child(note(format!("{label}: {}", tool_version_summary(tool)), p, t));
    }
    if let Some(error) = info.and_then(|info| info.tool_inspection_error.as_ref()) {
        copy = copy.child(note(error.clone(), p, t).color(red));
    }
    if let Some(check) = host.devices_ui().ssh_editor.checks.get(&config.id) {
        let (key, said) = (format!("ssh-check-{}", config.id), describe_device_host_check(check));
        let failed = matches!(check, DeviceHostCheck::Failed { .. });
        copy = copy.child(if failed { alert_note(&key, said, p, t) } else { status_note(&key, said, p, t) });
    } else if let Some(check) = &entry.last_check_message {
        copy = copy.child(status_note(&format!("ssh-check-{}", config.id), check.clone(), p, t));
    }
    if let Some(error) = &entry.maintenance.last_error {
        copy = copy.child(alert_note(&format!("ssh-err-{}", config.id), error.clone(), p, t));
    }
    let (badge_label, tone) = status_badge(info);
    let actions = row()
        .key(format!("ssh-actions-{}", config.id))
        .gap(4.0)
        .items_center()
        .child(badge(badge_label, tone, false, p, t))
        .child(ssh_primary_action::<H>(config, info, (streaming, agent_access), look))
        .child(ssh_more_menu(host, config, look));
    row()
        .key(format!("ssh-host-{}", config.id))
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .child(icon(&lucide::SERVER, 16.0).color(p.text2))
        .child(copy)
        .child(actions)
}

/// The one thing to do next with a host: install what is missing, or connect, refresh or retry.
fn ssh_primary_action<H: DevicesHost>(
    config: &SshDeviceHostConfig,
    info: Option<&DeviceHostInfo>,
    (streaming, agent_access): (bool, bool),
    look: &Look,
) -> El {
    let status = info.map(|info| info.status);
    let host_id = config.id.clone();
    let agent_missing = agent_access
        && status == Some(DeviceHostStatus::Ready)
        && tool_missing(info.and_then(|info| info.tools.as_ref()).map(|tools| &tools.agent));
    let install = match status {
        Some(DeviceHostStatus::NeedsConsent) => Some(("Install…", "Install on", look.busy || !streaming)),
        _ if agent_missing => Some(("Install agent tools…", "Install agent tools on", look.busy)),
        _ => None,
    };
    let key = format!("ssh-act-{}", config.id);
    if let Some((label, named, disabled)) = install {
        return look
            .button::<H>(key, label)
            .aria_label(format!("{named} {}", config.label))
            .variant(Variant::Filled)
            .disabled(disabled)
            .on_press(move |h, _tx| h.devices_ui_mut().ssh_editor.install_confirm = Some(host_id.clone()))
            .build(&look.p, &look.t);
    }
    let label = match status {
        Some(DeviceHostStatus::Error) => "Retry",
        Some(DeviceHostStatus::Ready) => "Refresh",
        _ => "Connect",
    };
    let progress = matches!(status, Some(DeviceHostStatus::Installing | DeviceHostStatus::Starting));
    look.button::<H>(key, label)
        .aria_label(format!("{label} {}", config.label))
        .disabled(look.busy || progress || !streaming)
        .on_press(move |h, tx| {
            h.on_device_command(DevicesCommand::ConnectSshHost { host_id: host_id.clone() }, tx);
        })
        .build(&look.p, &look.t)
}

fn ssh_more_menu<H: DevicesHost>(host: &H, config: &SshDeviceHostConfig, look: &Look) -> El {
    let ui = host.devices_ui();
    let key = format!("ssh-more-{}", config.id);
    let open = ui.ssh_editor.menu_for.as_deref() == Some(config.id.as_str());
    let id = config.id.clone();
    let trigger = look
        .button::<H>(key.clone(), &format!("More for {}", config.label))
        .aria_label(format!("More for {}", config.label))
        .icon(&lucide::ELLIPSIS)
        .icon_only()
        .disabled(look.busy)
        .on_press(move |h, _tx| {
            let ui = h.devices_ui_mut();
            ui.ssh_editor.menu_for = if open { None } else { Some(id.clone()) };
            ui.menu_highlight = None;
        })
        .build(&look.p, &look.t);
    let group = row().child(menu_trigger(trigger, open));
    if !open {
        return group;
    }
    let id = config.id.clone();
    let test_draft = ssh_device_host_draft(config);
    let edit_config = config.clone();
    let handlers = MenuHandlers {
        select: Rc::new(move |h: &mut H, item: &str, tx: &mut Tx| {
            h.devices_ui_mut().ssh_editor.menu_for = None;
            match item {
                "test" => h.on_device_command(DevicesCommand::TestSshHost { draft: test_draft.clone() }, tx),
                "edit" => open_editor(h, Some(&edit_config)),
                _ => h.devices_ui_mut().ssh_editor.remove_confirm = Some(id.clone()),
            }
        }),
        highlight: Rc::new(|h: &mut H, row| h.devices_ui_mut().menu_highlight = row),
        dismiss: Box::new(|h: &mut H, _tx| h.devices_ui_mut().ssh_editor.menu_for = None),
    };
    group.child(menu::<H>(
        &format!("{key}-menu"),
        &key,
        &[
            MenuEntry::item(MenuItem::new("test", "Test connection")),
            MenuEntry::item(MenuItem::new("edit", "Edit…")),
            MenuEntry::Separator,
            MenuEntry::item(MenuItem::new("remove", "Remove…")),
        ],
        ui.menu_highlight,
        handlers,
        &Motion::new(look.reduced),
        &look.p,
        &look.t,
    ))
}

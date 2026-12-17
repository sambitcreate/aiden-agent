//! Environment → Devices tab (`renderer/components/devices-panel.tsx`, `device-viewer.tsx`).

use std::rc::Rc;

use aiden_devices::client::{DeviceEventFeedUpdate, DeviceTab, DeviceTarget, fitted_screen_size};
use aiden_devices::device_3d::frame_blocker_label;
use aiden_devices::shared::devices::{
    DEVICE_SETUP_NOTICE, DeviceActionKind, DeviceAppearance, DeviceHostInfo, DeviceHostKind, DeviceHostStatus,
    DeviceKind, DeviceOrientationValue, DevicePlatform, DevicePlatformAvailability, DeviceServiceState,
    DeviceStreamGrant, DeviceSummary, DeviceTextSize, LOCAL_DEVICE_HOST_ID,
};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem};
use aiden_ui::{Pal, Type};
use rune::{El, Icon, Key, Tx, col, el, icon, row, text};

use crate::controls::{sr_only, tx_switch};
use crate::features::{
    DeviceTools, alert_note, device_ax_label, device_keys_ready, device_record_control, device_screenshot_control,
    note, rail_menu_button, status_note,
};
use crate::host::{
    DevicesCommand, DevicesHost, DevicesUiState, RailMenu, ViewerMode, ViewerStreamStatus, read_device_settings,
    shown_session, start_device_action, start_shown_device_action,
};
use crate::host_diagnostics::device_host_diagnostics;
use crate::mini_player::device_mini_player_source;
use crate::screen::{shown_ax_rect, surface_3d, touch_dots, touch_surface};
use crate::tools_panel::{
    DEVICE_ORIENTATION_OPTIONS, DEVICE_TEXT_SIZE_OPTIONS, device_android_fold_controls, device_duo_controls,
    device_tools_drawer,
};

pub const DEVICES_PANEL_KEY: &str = "devices-panel";
pub const DEVICES_SCREEN_KEY: &str = "devices-viewer-screen";

/// The gap kept around the screen inside its stage.
const STAGE_PADDING: f32 = 8.0;

/// Viewer status label (`deviceStatusLabel`).
pub fn device_status_label(status: ViewerStreamStatus, input_connected: bool) -> &'static str {
    match status {
        ViewerStreamStatus::Connecting => "Connecting…",
        ViewerStreamStatus::Live if input_connected => "Live",
        ViewerStreamStatus::Live => "Live, input reconnecting…",
        ViewerStreamStatus::Reconnecting => "Reconnecting…",
        ViewerStreamStatus::Offline => "Disconnected",
    }
}

/// Acquires or reuses a cached device stream grant (`DeviceGrantCache`).
pub fn acquire_viewer_grant(
    ui: &DevicesUiState,
    now_ms: i64,
    mint: impl FnOnce() -> Result<DeviceStreamGrant, String>,
) -> Result<DeviceStreamGrant, String> {
    ui.grant_cache.get_or_mint(now_ms, mint)
}

/// Applies a chunk of the simulator's foreground-app stream.
pub fn ingest_foreground_chunk(ui: &mut DevicesUiState, chunk: &[u8]) {
    if let Some(app) = ui.foreground_feed.push(chunk).pop() {
        ui.foreground_app = app.map(|app| app.id);
    }
}

/// Applies what an event feed read: new events, or the end of the stream and why.
pub fn apply_event_feed_updates(ui: &mut DevicesUiState, updates: impl IntoIterator<Item = DeviceEventFeedUpdate>) {
    for update in updates {
        match update {
            DeviceEventFeedUpdate::Events(batch) => {
                ui.log.error = None;
                ui.log.buffer.apply(batch);
            }
            DeviceEventFeedUpdate::Ended(error) => ui.log.error = error,
        }
    }
}

/// The panel's look, and whether it has room for explanations.
struct Kit {
    p: Pal,
    t: Type,
    reduced: bool,
    compact: bool,
    pending: bool,
}

impl Kit {
    fn button<H: DevicesHost>(&self, key: impl Into<String>, label: &str) -> Button<H> {
        Button::<H>::new(key.into(), label).variant(Variant::Muted).size(Size::Small).reduced(self.reduced)
    }

    /// An explanation: in a narrow panel only assistive technology reads it.
    fn explain(&self, copy: &str) -> El {
        let line = note(copy, &self.p, &self.t);
        if self.compact { sr_only(line) } else { line }
    }

    /// `Empty`: a centered icon and title with what to do about it.
    fn empty(&self, key: &str, glyph: &'static Icon, title: &str) -> El {
        col()
            .key(key.to_owned())
            .role("region")
            .label(title.to_owned())
            .w_full()
            .h_full()
            .min_h(0.0)
            .items_center()
            .justify_center()
            .px(16.0)
            .py(16.0)
            .gap(8.0)
            .child(icon(glyph, 20.0).color(self.p.text2))
            .child(text(title.to_owned()).font(self.t.strong).color(self.p.text))
    }

    fn with_error(&self, parent: El, error: Option<&str>) -> El {
        match error {
            Some(error) => parent.child(alert_note("devices-error", error, &self.p, &self.t)),
            None => parent,
        }
    }
}

fn command<H: DevicesHost>(command: DevicesCommand) -> impl Fn(&mut H, &mut Tx) + 'static {
    move |h, tx| h.on_device_command(command.clone(), tx)
}

fn start_host<H: DevicesHost>(host_id: &str) -> impl Fn(&mut H, &mut Tx) + 'static {
    command(DevicesCommand::StartHost { host_id: host_id.to_owned() })
}

/// Renders the Environment → Devices panel.
pub fn devices_panel<H: DevicesHost>(host: &H) -> El {
    let (p, t, reduced) = host.devices_kit();
    let ui = host.devices_ui();
    let kit = Kit { p, t, reduced, compact: ui.compact, pending: ui.maintenance.in_progress };
    let Some(state) = host.device_state() else {
        return render_unread::<H>(ui, &kit);
    };
    let detail = state.host_statuses.get(LOCAL_DEVICE_HOST_ID).and_then(|status| status.detail.as_deref());
    let error = ui.maintenance.last_error.as_deref().or(ui.load_error.as_deref());
    // Paired Macs stay usable while this Mac's own helpers are unavailable, e.g. without Xcode. SSH
    // hosts are listed (with Connect) even then, since the user reaches them from here.
    let remote_ready = state.consent.streaming
        && state.hosts.iter().any(|h| {
            h.kind == DeviceHostKind::Ssh || (h.kind == DeviceHostKind::Peer && h.status == DeviceHostStatus::Ready)
        });
    match state.host_status {
        _ if remote_ready => render_ready(host, state, error, &kit),
        DeviceHostStatus::Ready => render_ready(host, state, error, &kit),
        DeviceHostStatus::Disabled | DeviceHostStatus::NeedsConsent => {
            let blocked = state.host_status == DeviceHostStatus::Disabled || kit.pending;
            let view = kit
                .empty("devices-consent", &lucide::SMARTPHONE, "Simulators")
                .child(kit.explain(
                    "Watch and control iOS Simulators from Xcode and Android Emulators from Android Studio here, and let Aiden drive them while you watch.",
                ))
                .child(kit.explain(detail.unwrap_or(DEVICE_SETUP_NOTICE)));
            kit.with_error(view, error).child(
                kit.button::<H>("devices-enable-consent", "Set up simulator streaming")
                    .disabled(blocked)
                    .on_press(command(DevicesCommand::SetEnabled { enabled: true }))
                    .build(&kit.p, &kit.t),
            )
        }
        DeviceHostStatus::Installing | DeviceHostStatus::Starting => {
            let title = if state.host_status == DeviceHostStatus::Installing {
                "Installing simulator helpers…"
            } else {
                "Starting simulator helpers…"
            };
            let view = kit.empty(DEVICES_PANEL_KEY, &lucide::SMARTPHONE, title).child(status_note(
                "devices-install-detail",
                detail.unwrap_or("This usually takes a few seconds."),
                &kit.p,
                &kit.t,
            ));
            match device_host_diagnostics(host) {
                Some(diagnostics) => view.child(diagnostics),
                None => view,
            }
        }
        DeviceHostStatus::Stopped => {
            let view = kit
                .empty(DEVICES_PANEL_KEY, &lucide::SMARTPHONE, "Simulators")
                .child(kit.explain("The simulator helpers are installed but not running."));
            kit.with_error(view, error).child(
                kit.button::<H>("devices-start-helper", "Start")
                    .disabled(kit.pending)
                    .on_press(start_host(LOCAL_DEVICE_HOST_ID))
                    .build(&kit.p, &kit.t),
            )
        }
        DeviceHostStatus::Unavailable | DeviceHostStatus::Error => {
            let title = if state.host_status == DeviceHostStatus::Unavailable {
                "Simulators unavailable"
            } else {
                "Simulator helpers stopped"
            };
            let reason = state.unavailable_reason.as_deref().or(detail);
            let view = kit.empty(DEVICES_PANEL_KEY, &lucide::TRIANGLE_ALERT, title).child(note(
                reason.unwrap_or("Something went wrong starting the simulator helpers."),
                &kit.p,
                &kit.t,
            ));
            let view = kit.with_error(view, error).child(
                kit.button::<H>("devices-try-again", "Try again")
                    .disabled(kit.pending)
                    .on_press(start_host(LOCAL_DEVICE_HOST_ID))
                    .build(&kit.p, &kit.t),
            );
            match device_host_diagnostics(host) {
                Some(diagnostics) => view.child(diagnostics),
                None => view,
            }
        }
    }
}

/// Before the first service state arrives, or after reading it failed.
fn render_unread<H: DevicesHost>(ui: &DevicesUiState, kit: &Kit) -> El {
    let Some(error) = &ui.load_error else {
        let copy = "Checking simulator setup…";
        return kit.empty(DEVICES_PANEL_KEY, &lucide::SMARTPHONE, "Simulators").child(status_note(
            "devices-checking",
            copy,
            &kit.p,
            &kit.t,
        ));
    };
    kit.empty(DEVICES_PANEL_KEY, &lucide::TRIANGLE_ALERT, "Couldn’t check simulator setup")
        .child(alert_note("devices-load-error", error.clone(), &kit.p, &kit.t))
        .child(
            kit.button::<H>("devices-retry-load", "Try again")
                .on_press(command(DevicesCommand::Refresh))
                .build(&kit.p, &kit.t),
        )
}

fn render_ready<H: DevicesHost>(host: &H, state: &DeviceServiceState, error: Option<&str>, kit: &Kit) -> El {
    let ui = host.devices_ui();
    let shown = shown_session(Some(state), ui);
    let mut panel = col().key(DEVICES_PANEL_KEY).w_full().h_full().min_h(0.0).px(12.0).py(12.0).gap(8.0);
    if let Some(strip) = tab_strip::<H>(state, ui, shown.as_ref(), kit) {
        panel = panel.child(strip);
    }
    let device = shown
        .and_then(|key| state.devices.iter().find(|d| d.host_id == key.0 && d.id == key.1).map(|device| (key, device)));
    if let Some((key, device)) = device {
        if ui.floating_session.as_ref() == Some(&key) {
            return panel.child(floating_placeholder::<H>(&key, device, kit));
        }
        return render_viewer(host, panel, &key, device, kit);
    }
    panel = kit.with_error(panel, error).child(consent_row::<H>(
        "devices-agent-access",
        "Let Aiden use simulators",
        "In chats, Aiden can open a simulator or emulator on this Mac and tap, type, and install apps with agent-device while you watch. Turning this on installs agent-device from npm.",
        state.consent.agent_access,
        |enabled| DevicesCommand::SetAgentAccess { enabled },
        kit,
    ));
    if state.host_status == DeviceHostStatus::Ready {
        panel = panel.child(consent_row::<H>(
            "devices-share-paired",
            "Share with paired Macs",
            "Paired Macs you allowed to control simulators can watch and control this Mac's simulators and emulators while Aiden is open. Turning this off disconnects them.",
            state.consent.peer_sharing,
            |enabled| DevicesCommand::SetShareWithPairedHosts { enabled },
            kit,
        ));
    }
    panel.child(device_list::<H>(state, ui.active_chat_id.is_some(), kit))
}

fn consent_row<H: DevicesHost>(
    key: &str,
    label: &str,
    description: &str,
    granted: bool,
    change: fn(bool) -> DevicesCommand,
    kit: &Kit,
) -> El {
    let control = tx_switch::<H>(key, label, (granted, kit.pending), command(change(!granted)), &kit.p)
        .description(description.to_owned());
    row()
        .key(format!("{key}-row"))
        .w_full()
        .gap(12.0)
        .items_center()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(label.to_owned()).font(kit.t.small_strong).color(kit.p.text))
                .child(kit.explain(description)),
        )
        .child(control)
}

/// This chat's device tabs, shown once there is more than one thing to switch between.
fn tab_strip<H: DevicesHost>(
    state: &DeviceServiceState,
    ui: &DevicesUiState,
    shown: Option<&(String, String)>,
    kit: &Kit,
) -> Option<El> {
    let chat_id = ui.active_chat_id.as_deref()?;
    let tabs = ui.workspace.tabs(chat_id);
    let sessions: Vec<DeviceTarget> = state
        .sessions
        .iter()
        .filter(|session| session.chat_id == chat_id)
        .map(|session| (session.host_id.clone(), session.device_id.clone()))
        .collect();
    let visible: Vec<DeviceTab> = tabs.visible(&sessions, |host_id, device_id| {
        state.devices.iter().find(|d| d.host_id == host_id && d.id == device_id).map(|d| d.name.clone())
    });
    let entries = visible.len() + usize::from(tabs.picker);
    if entries < 2 {
        return None;
    }
    let mut strip = row().key("devices-tab-strip").role("tablist").label("Open devices").w_full().flex_wrap().gap(4.0);
    for tab in visible {
        let target = (tab.host_id.clone(), tab.device_id.clone());
        let selected = shown == Some(&target);
        strip = strip.child(strip_tab::<H>(
            format!("device-tab-{}-{}", tab.host_id, tab.device_id),
            &tab.title,
            selected,
            Some((tab.key, target)),
            kit,
        ));
    }
    if tabs.picker {
        strip = strip.child(strip_tab::<H>("device-tab-picker".to_owned(), "Device", shown.is_none(), None, kit));
    }
    Some(strip)
}

fn strip_tab<H: DevicesHost>(
    key: String,
    title: &str,
    selected: bool,
    target: Option<(String, (String, String))>,
    kit: &Kit,
) -> El {
    kit.button::<H>(key, title)
        .variant(if selected { Variant::Muted } else { Variant::Transparent })
        .on_press(move |h, _tx| {
            let ui = h.devices_ui_mut();
            let Some(chat_id) = ui.active_chat_id.clone() else { return };
            let tab = target.as_ref().map(|(tab, _)| tab.as_str());
            ui.selected_session = target.as_ref().map(|(_, device)| device.clone());
            ui.workspace.update_tabs(&chat_id, |tabs| match tab {
                Some(tab) => tabs.select(tab),
                None => tabs.open_picker(),
            });
        })
        .build(&kit.p, &kit.t)
        .role("tab")
        .focus_selected(selected)
}

fn floating_placeholder<H: DevicesHost>(key: &(String, String), device: &DeviceSummary, kit: &Kit) -> El {
    let (host_id, device_id) = key.clone();
    kit.empty(
        "devices-floating-placeholder",
        &lucide::PICTURE_IN_PICTURE_2,
        &format!("{} is floating over the chat.", device.name),
    )
    .child(
        kit.button::<H>("devices-dock-btn", "Dock in this tab")
            .on_press(command(DevicesCommand::DockSession { host_id, device_id }))
            .build(&kit.p, &kit.t),
    )
}

fn device_list<H: DevicesHost>(state: &DeviceServiceState, has_chat: bool, kit: &Kit) -> El {
    let (p, t) = (&kit.p, &kit.t);
    let title = "Simulators and emulators";
    let refresh = kit
        .button::<H>("devices-refresh", "Refresh simulators")
        .aria_label("Refresh simulators")
        .variant(Variant::Transparent)
        .icon(&lucide::REFRESH_CW)
        .icon_only()
        .disabled(kit.pending)
        .on_press(command(DevicesCommand::Refresh));
    let mut list = col()
        .key("devices-list")
        .role("region")
        .label(title)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .gap(12.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(text(title).font(t.small_strong).color(p.text2))
                .child(refresh.build(p, t)),
        );
    if !has_chat {
        list = list.child(note("Open a chat to attach a simulator to it.", p, t));
    }
    // A lone Mac keeps the flat list; paired Macs and SSH hosts add one group per host.
    if state.hosts.iter().any(|h| h.kind != DeviceHostKind::Local) {
        for info in &state.hosts {
            list = list.child(host_group::<H>(info, state, has_chat, kit));
        }
    } else if let Some(local) = state.hosts.iter().find(|h| h.id == LOCAL_DEVICE_HOST_ID) {
        for section in platform_sections::<H>(local, &state.devices.iter().collect::<Vec<_>>(), has_chat, kit) {
            list = list.child(section);
        }
    }
    list
}

/// Why a host lists no devices right now, or `None` when it is ready.
fn host_note(info: &DeviceHostInfo) -> Option<String> {
    if info.status == DeviceHostStatus::Ready {
        return None;
    }
    if let Some(detail) = &info.detail {
        return Some(detail.clone());
    }
    if info.kind != DeviceHostKind::Local {
        return Some(format!("{} is not sharing simulators right now.", info.name));
    }
    let copy = match info.status {
        DeviceHostStatus::NeedsConsent => "Simulator streaming is not set up on this Mac.",
        DeviceHostStatus::Installing => "Installing simulator helpers…",
        DeviceHostStatus::Starting => "Starting simulator helpers…",
        DeviceHostStatus::Stopped => "The simulator helpers are installed but not running.",
        DeviceHostStatus::Unavailable => "Simulators are unavailable on this Mac.",
        DeviceHostStatus::Error => "The simulator helpers stopped.",
        DeviceHostStatus::Disabled | DeviceHostStatus::Ready => return None,
    };
    Some(copy.to_owned())
}

/// What a host that is not running offers: its button's key, label, and command.
fn host_action(info: &DeviceHostInfo) -> Option<(String, &'static str, DevicesCommand)> {
    let host_id = info.id.clone();
    let retry = format!("host-retry-{host_id}");
    match (info.kind, info.status) {
        (_, DeviceHostStatus::Ready) => None,
        (DeviceHostKind::Peer, _) => Some((retry, "Try again", DevicesCommand::Refresh)),
        (DeviceHostKind::Ssh, DeviceHostStatus::Stopped) => {
            Some((format!("ssh-connect-{host_id}"), "Connect", DevicesCommand::ConnectSshHost { host_id }))
        }
        (DeviceHostKind::Local, DeviceHostStatus::Stopped) => {
            Some((format!("host-start-{host_id}"), "Start", DevicesCommand::StartHost { host_id }))
        }
        (_, DeviceHostStatus::Error | DeviceHostStatus::Unavailable) => {
            Some((retry, "Try again", DevicesCommand::StartHost { host_id }))
        }
        _ => None,
    }
}

fn host_group<H: DevicesHost>(info: &DeviceHostInfo, state: &DeviceServiceState, has_chat: bool, kit: &Kit) -> El {
    let (p, t) = (&kit.p, &kit.t);
    let mut header = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(icon(&lucide::MONITOR, 16.0).color(p.text2))
        .child(text(info.name.clone()).font(t.small_strong).color(p.text).grow(1.0).min_w(0.0).truncate());
    if let Some((key, label, action)) = host_action(info) {
        header = header.child(
            kit.button::<H>(key, label)
                .aria_label(format!("{label} {}", info.name))
                .variant(Variant::Transparent)
                .disabled(kit.pending)
                .on_press(command(action))
                .build(p, t),
        );
    }
    let mut group = col()
        .key(format!("devices-host-{}", info.id))
        .role("region")
        .label(info.name.clone())
        .w_full()
        .gap(6.0)
        .child(header);
    if let Some(copy) = host_note(info) {
        return group.child(note(copy, p, t));
    }
    let devices: Vec<&DeviceSummary> = state.devices.iter().filter(|d| d.host_id == info.id).collect();
    for section in platform_sections::<H>(info, &devices, has_chat, kit) {
        group = group.child(section);
    }
    group
}

const IOS_EMPTY: &str = "No iOS simulators found. Add one in Xcode under Window → Devices and Simulators.";

/// One host's devices, one section per platform. A platform the host cannot run says why (missing
/// Xcode, no Android SDK) instead of listing nothing. A host that did not report its platforms
/// keeps the plain list.
fn platform_sections<H: DevicesHost>(
    info: &DeviceHostInfo,
    devices: &[&DeviceSummary],
    has_chat: bool,
    kit: &Kit,
) -> Vec<El> {
    let (p, t) = (&kit.p, &kit.t);
    let local = info.kind == DeviceHostKind::Local;
    let platforms = info.platforms.clone().unwrap_or_else(|| {
        [DevicePlatform::Ios, DevicePlatform::Android]
            .into_iter()
            .filter(|platform| devices.iter().any(|device| device.platform == *platform))
            .map(|platform| DevicePlatformAvailability { platform, available: true, reason: None })
            .collect()
    });
    if platforms.is_empty() {
        let copy =
            if local { IOS_EMPTY.to_owned() } else { format!("No simulators or emulators found on {}.", info.name) };
        return vec![note(copy, p, t)];
    }
    let section = |availability: DevicePlatformAvailability| {
        let (slug, title, name, empty) = match availability.platform {
            DevicePlatform::Ios => ("ios", "iOS Simulators", "iOS", IOS_EMPTY),
            DevicePlatform::Android => (
                "android",
                "Android Emulators",
                "Android",
                "No Android emulators found. Create one in Android Studio's Device Manager.",
            ),
        };
        let mut section = col()
            .key(format!("devices-{}-{slug}", info.id))
            .role("region")
            .label(title)
            .w_full()
            .gap(4.0)
            .child(text(title).font(t.small_strong).color(p.text2));
        let mut rows = col().role("list").w_full().gap(4.0);
        let mut listed = false;
        for device in devices.iter().filter(|device| device.platform == availability.platform) {
            listed = true;
            rows = rows.child(device_row::<H>(device, has_chat, kit));
        }
        if listed {
            section = section.child(rows);
        } else if availability.available {
            section = section.child(note(empty, p, t));
        } else {
            let place = if local { "this Mac" } else { info.name.as_str() };
            let reason = availability.reason.unwrap_or_else(|| format!("{name} devices are unavailable on {place}."));
            section = section.child(note(reason, p, t));
        }
        section
    };
    platforms.into_iter().map(section).collect()
}

fn device_row<H: DevicesHost>(device: &DeviceSummary, has_chat: bool, kit: &Kit) -> El {
    let (p, t) = (&kit.p, &kit.t);
    let (action, spoken) = if device.booted { ("Open", "Open") } else { ("Boot & open", "Boot and open") };
    let version = if device.booted { format!("{} · Booted", device.version) } else { device.version.clone() };
    let (host_id, device_id) = (device.host_id.clone(), device.id.clone());
    let glyph = if device.kind == DeviceKind::Ipad { &lucide::TABLET } else { &lucide::SMARTPHONE };
    row()
        .key(format!("device-row-{host_id}-{device_id}"))
        .role("listitem")
        .label(device.name.clone())
        .w_full()
        .gap(8.0)
        .items_center()
        .child(icon(glyph, 16.0).color(p.text2))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(device.name.clone()).font(t.small_strong).color(p.text).truncate())
                .child(text(version).font(t.small).color(p.text2).truncate()),
        )
        .child(
            kit.button::<H>(format!("open-{host_id}-{device_id}"), action)
                .aria_label(format!("{spoken} {}", device.name))
                .disabled(!has_chat || kit.pending)
                .on_press(command(DevicesCommand::OpenDevice { host_id, device_id }))
                .build(p, t),
        )
}

fn render_viewer<H: DevicesHost>(host: &H, panel: El, key: &(String, String), device: &DeviceSummary, kit: &Kit) -> El {
    let (p, t) = (&kit.p, &kit.t);
    let ui = host.devices_ui();
    let tools = DeviceTools {
        device: key,
        platform: device.platform,
        streaming: ui.stream_status == ViewerStreamStatus::Live,
        p,
        t,
        reduced: kit.reduced,
    };
    let status = device_status_label(ui.stream_status, ui.input_connected);
    let version = text(device.version.clone()).font(t.small).color(p.text2).truncate();
    let header = row()
        .key("devices-viewer-header")
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(device.name.clone()).font(t.small_strong).color(p.text).truncate())
                .child(if kit.compact { sr_only(version) } else { version }),
        )
        .child(text(status).key("device-viewer-status").role("status").label(status).font(t.small).color(p.text2));
    let mut stage = col()
        .key("devices-viewer-stage")
        .w_full()
        .grow(1.0)
        .min_h(200.0)
        .min_w(0.0)
        .radius(RADII.control)
        .fill(p.well)
        .items_center()
        .justify_center()
        .gap(8.0)
        .on_layout(|h: &mut H, rect: [f32; 4]| h.devices_ui_mut().stage_rect = Some(rect))
        .child(viewer_screen(host, device, &tools));
    if host.device_tools_connected() {
        let fold = if device.platform == DevicePlatform::Android {
            device_android_fold_controls(host, &tools)
        } else {
            device_duo_controls(host, &tools)
        };
        if let Some(fold) = fold {
            stage = stage.child(fold);
        }
    }
    let panel = panel
        .key("devices-viewer")
        .role("region")
        .label(device.name.clone())
        .child(header)
        .child(stage)
        .child(viewer_rail(host, &tools));
    if !ui.tools_drawer_open || !host.device_tools_connected() {
        return panel;
    }
    panel.child(device_tools_drawer(host, &tools).on_key(|h: &mut H, ev, tx| {
        if ev.key != Key::Escape {
            return false;
        }
        h.devices_ui_mut().tools_drawer_open = false;
        tx.focus("viewer-tools-toggle", true);
        true
    }))
}

/// The screen's shape before its first frame reports one.
fn default_screen_size(device: &DeviceSummary) -> (f64, f64) {
    if device.platform == DevicePlatform::Android {
        return (1080.0, 2400.0);
    }
    device_mini_player_source(device.kind)
}

/// The device in its 3D body, which fills the stage (`.device-viewer-3d`).
fn viewer_3d<H: DevicesHost>(ui: &DevicesUiState, device: &DeviceSummary, tools: &DeviceTools<'_>) -> El {
    let name = &device.name;
    let duo = ui.duo_screen.is_some();
    let label = if duo {
        format!(
            "{name} in 3D. Drag a display to touch, drag around the device or swipe with two fingers to turn it, and \
             pinch over it to open or close the hinge; type to send keys while focused."
        )
    } else {
        format!(
            "{name} in 3D. Drag the screen to touch, drag around the device or swipe with two fingers to turn it, and \
             pinch to zoom; type to send keys while focused."
        )
    };
    let surface = col()
        .key(DEVICES_SCREEN_KEY)
        .role("group")
        .label(label)
        .role_description(tools.noun())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .radius(RADII.control)
        .on_layout(|h: &mut H, rect: [f32; 4]| h.devices_ui_mut().screen_rect = Some(rect));
    let surface = surface_3d::<H>(surface, tools.device, tools.local());
    let Some(frame) = &ui.frame else { return surface };
    surface.child(
        el().key("devices-viewer-frame")
            .role("img")
            .label(format!("{name} in 3D"))
            .w_full()
            .h_full()
            .pixels(frame.pixels()),
    )
}

/// The flat screen, sized to the largest picture that fits the stage so a touch lands where it is
/// made. The host already turned the frame upright.
fn viewer_screen<H: DevicesHost>(host: &H, device: &DeviceSummary, tools: &DeviceTools<'_>) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    if ui.frame_3d_ready {
        return viewer_3d::<H>(ui, device, tools);
    }
    let source = ui.frame_size.map_or_else(|| default_screen_size(device), |(w, h)| (f64::from(w), f64::from(h)));
    let stage = ui.stage_rect.map_or((0.0, 0.0), |rect| (rect[2], rect[3]));
    let space = (f64::from(stage.0 - 2.0 * STAGE_PADDING), f64::from(stage.1 - 2.0 * STAGE_PADDING));
    let (width, height) = fitted_screen_size(source.0 / source.1.max(1.0), space);
    let size = (width.max(1.0) as f32, height.max(1.0) as f32);
    let screen = col()
        .key(DEVICES_SCREEN_KEY)
        // ARIA's `application`: Rune has no such role, and drops the description of a role it does not know.
        .role("group")
        .label(format!("{} screen. Click or drag to touch; type to send keys while focused.", device.name))
        .role_description(format!("{} screen", tools.noun()))
        .w(size.0)
        .h(size.1)
        .radius(RADII.control)
        .on_layout(|h: &mut H, rect: [f32; 4]| h.devices_ui_mut().screen_rect = Some(rect));
    let mut screen = touch_surface::<H>(screen, tools.device, size, tools.local());
    if let Some(frame) = &ui.frame {
        let label = format!("{} screen", device.name);
        screen = screen
            .child(el().key("devices-viewer-frame").role("img").label(label).w_full().h_full().pixels(frame.pixels()));
    } else if ui.stream_status == ViewerStreamStatus::Offline {
        screen = screen
            .items_center()
            .justify_center()
            .child(text(format!("The {} stream stopped.", tools.noun())).font(t.small).color(p.text2));
    }
    if ui.ax_overlay_enabled {
        for node in host.device_ax_nodes() {
            let frame = shown_ax_rect(ui, node.frame);
            screen = screen.child(
                el().key(format!("device-ax-frame-{}", node.id))
                    .absolute(frame.x as f32 * size.0, frame.y as f32 * size.1)
                    .w((frame.width as f32 * size.0).max(1.0))
                    .h((frame.height as f32 * size.1).max(1.0))
                    .border(1.0, p.accent),
            );
        }
        if let Some((hover, frame)) = ui.ax_hover.as_ref().zip(ui.ax_hover_frame) {
            screen = screen.child(device_ax_label(hover, &shown_ax_rect(ui, frame), size, p, t));
        }
    }
    for dot in touch_dots(ui, size, p) {
        screen = screen.child(dot);
    }
    screen
}

fn viewer_action<H: DevicesHost>(device: &(String, String), action: &str) -> impl Fn(&mut H, &mut Tx) + 'static {
    let (host_id, device_id) = device.clone();
    command(DevicesCommand::ViewerAction { host_id, device_id, action: action.to_owned() })
}

fn viewer_rail<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let connected = host.device_tools_connected();
    let android = tools.platform == DevicePlatform::Android;
    let mut rail = row()
        .key("devices-viewer-rail")
        .role("toolbar")
        .label(if android { "Emulator controls" } else { "Simulator controls" })
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(2.0);
    let buttons: &[(&str, &str, &str, &'static Icon)] = if android {
        &[
            ("viewer-rail-back", "back", "Back", &lucide::ARROW_LEFT),
            ("viewer-rail-home", "home", "Home", &lucide::HOUSE),
            ("viewer-rail-recents", "recents", "Recents", &lucide::SQUARE),
            ("viewer-rail-power", "power", "Power", &lucide::LOCK),
        ]
    } else {
        &[
            ("viewer-rail-home", "home", "Home", &lucide::HOUSE),
            ("viewer-rail-lock", "lock", "Lock", &lucide::LOCK),
            ("viewer-rail-rotate", "rotate", "Rotate", &lucide::ROTATE_CW),
        ]
    };
    for (key, action, label, glyph) in buttons.iter().copied() {
        rail = rail.child(
            tools
                .icon_button::<H>(key, label, glyph)
                .disabled(!device_keys_ready(tools.platform, tools.streaming))
                .on_press(viewer_action(tools.device, action))
                .build(p, t),
        );
    }
    if android {
        rail = rail.child(android_rotate(host, tools, connected));
    }
    if connected {
        rail = rail.child(appearance_button::<H>(ui, tools)).child(text_size_menu(host, tools));
    }
    rail = rail.child(device_screenshot_control(host, tools));
    if tools.local() {
        rail = rail.child(device_record_control(host, tools));
    }
    rail = view_buttons(rail, host, tools);
    let open = ui.tools_drawer_open;
    let toggle = tools
        .icon_button::<H>("viewer-tools-toggle", "Device tools", &lucide::SLIDERS_HORIZONTAL)
        .variant(if open { Variant::Muted } else { Variant::Transparent })
        .pressed(open)
        .expanded(open)
        .on_press(move |h, tx| {
            h.devices_ui_mut().tools_drawer_open = !open;
            if !open {
                tx.focus("close-device-tools", true);
                if h.device_tools_connected() && h.devices_ui().controls.state().settings.is_none() {
                    read_device_settings(h, tx);
                }
            }
        });
    rail = rail.child(toggle.build(p, t)).child(el().grow(1.0));
    let (host_id, device_id) = tools.device.clone();
    if ui.can_float {
        let float = DevicesCommand::FloatSession { host_id: host_id.clone(), device_id: device_id.clone() };
        rail = rail.child(
            tools
                .icon_button::<H>("viewer-float", "Float over chat", &lucide::PICTURE_IN_PICTURE_2)
                .on_press(command(float))
                .build(p, t),
        );
    }
    let confirm = tools.device.clone();
    rail.child(
        tools
            .icon_button::<H>("viewer-shutdown", &format!("Shut down {}", tools.noun()), &lucide::POWER)
            .on_press(move |h, _tx| h.devices_ui_mut().shutdown_confirm = Some(confirm.clone()))
            .build(p, t),
    )
    .child(
        tools
            .icon_button::<H>("viewer-close", &format!("Close {}", tools.noun()), &lucide::X)
            .on_press(command(DevicesCommand::CloseSession { host_id, device_id }))
            .build(p, t),
    )
}

/// The choice between the 3D and flat views, and what the 3D view adds while it shows.
fn view_buttons<H: DevicesHost>(mut rail: El, host: &H, tools: &DeviceTools<'_>) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let blocked = ui.frame_blocker.is_some();
    let showing_3d = ui.viewer_mode == ViewerMode::Model3D && !blocked;
    for (key, label, mode, glyph) in [
        ("viewer-mode-3d", "3D view", ViewerMode::Model3D, &lucide::BOX),
        ("viewer-mode-flat", "Flat view", ViewerMode::Flat2D, &lucide::SMARTPHONE),
    ] {
        let on = (mode == ViewerMode::Model3D) == showing_3d;
        let button = tools
            .icon_button::<H>(key, label, glyph)
            .variant(if on { Variant::Muted } else { Variant::Transparent })
            .pressed(on);
        if mode == ViewerMode::Model3D && blocked {
            // Stays focusable, so the reason stays reachable.
            let reason = frame_blocker_label(ui.frame_blocker);
            rail = rail
                .child(button.build(p, t).aria_disabled(true).described_by(BLOCKER_KEY).opacity(DISABLED_OPACITY))
                .child(sr_only(text(reason).key(BLOCKER_KEY).label(reason)));
        } else {
            rail = rail.child(button.on_press(move |h, tx| h.on_viewer_mode_change(mode, tx)).build(p, t));
        }
    }
    if !ui.frame_3d_ready {
        return rail;
    }
    if let Some(attached) = ui.magic_keyboard {
        let label = if attached { "Detach Magic Keyboard" } else { "Attach Magic Keyboard" };
        rail = rail.child(
            tools
                .icon_button::<H>("viewer-magic-keyboard", label, &lucide::KEYBOARD)
                .variant(if attached { Variant::Muted } else { Variant::Transparent })
                .pressed(attached)
                .disabled(!tools.streaming)
                .on_press(|h: &mut H, tx| h.on_magic_keyboard_toggle(tx))
                .build(p, t),
        );
    }
    rail.child(
        tools
            .icon_button::<H>("viewer-restore-3d", "Restore 3D view", &lucide::ROTATE_3D)
            .on_press(|h: &mut H, tx| h.on_viewer_3d_reset(tx))
            .build(p, t),
    )
}

const BLOCKER_KEY: &str = "viewer-3d-blocker";

fn android_rotate<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>, connected: bool) -> El {
    let ui = host.devices_ui();
    let key = "viewer-rail-android-rotate";
    let rotate = tools.icon_button::<H>(key, "Rotate", &lucide::ROTATE_CW);
    if !connected {
        // Without typed actions the emulator can only be turned a step at a time.
        return rotate
            .disabled(!tools.streaming)
            .on_press(viewer_action(tools.device, "rotate"))
            .build(tools.p, tools.t);
    }
    let portrait = ui.frame_size.map(|(width, height)| width <= height);
    let mut entries = vec![MenuEntry::Label("Orientation".to_owned())];
    entries.extend(DEVICE_ORIENTATION_OPTIONS.iter().map(|(value, label)| MenuEntry::Checkbox {
        item: MenuItem::new(value, label),
        checked: portrait == Some(*value == "portrait"),
        sublabel: None,
    }));
    let device = tools.device.clone();
    let select = move |h: &mut H, value: &str, tx: &mut Tx| {
        if let Some(value) = DeviceOrientationValue::parse(value) {
            start_device_action(h, &device, DeviceActionKind::SetOrientation { value }, None, tx);
        }
    };
    let rotate = rotate.disabled(!tools.streaming || ui.controls.disabled());
    rail_menu_button(host, rotate, key, RailMenu::Orientation, (entries, Rc::new(select)), tools)
}

fn appearance_button<H: DevicesHost>(ui: &DevicesUiState, tools: &DeviceTools<'_>) -> El {
    let appearance = ui.controls.state().settings.as_ref().and_then(|settings| settings.appearance);
    let (label, glyph, value) = if appearance == Some(DeviceAppearance::Dark) {
        ("Switch to light appearance", &lucide::SUN, DeviceAppearance::Light)
    } else {
        ("Switch to dark appearance", &lucide::MOON, DeviceAppearance::Dark)
    };
    tools
        .icon_button::<H>("viewer-rail-appearance", label, glyph)
        .disabled(ui.controls.disabled())
        .on_press(move |h, tx| start_shown_device_action(h, DeviceActionKind::SetAppearance { value }, None, tx))
        .build(tools.p, tools.t)
}

fn text_size_menu<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> El {
    let ui = host.devices_ui();
    let current = ui.controls.state().settings.as_ref().and_then(|settings| settings.text_size);
    let mut entries = vec![MenuEntry::Label("Text size".to_owned())];
    entries.extend(DEVICE_TEXT_SIZE_OPTIONS.iter().map(|(value, label)| MenuEntry::Checkbox {
        item: MenuItem::new(value, label),
        checked: current.is_some() && DeviceTextSize::parse(value) == current,
        sublabel: None,
    }));
    let device = tools.device.clone();
    let select = move |h: &mut H, value: &str, tx: &mut Tx| {
        if let Some(value) = DeviceTextSize::parse(value).filter(|value| Some(*value) != current) {
            start_device_action(h, &device, DeviceActionKind::SetTextSize { value }, None, tx);
        }
    };
    let key = "viewer-rail-text-size";
    let button = tools
        .icon_button::<H>(key, "Text size", &lucide::A_LARGE_SMALL)
        .disabled(ui.controls.disabled() || current.is_none());
    rail_menu_button(host, button, key, RailMenu::TextSize, (entries, Rc::new(select)), tools)
}

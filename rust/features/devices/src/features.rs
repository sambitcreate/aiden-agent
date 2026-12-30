//! Device features UI helpers (`renderer/components/device-features.tsx`,
//! `device-ax-overlay.tsx`, `device-event-log-panel.tsx`, `device-feature-sections.tsx`,
//! `device-record-control.tsx`, `device-screenshot-control.tsx`).

use aiden_devices::client::{AxRect, event_log_time, filter_event_log, format_event_log};
use aiden_devices::shared::device_features::{
    DeviceFeatureAvailability, DeviceRecordingStatus, device_feature_capabilities, device_recording_max_ms,
};
use aiden_devices::shared::devices::{DevicePlatform, LOCAL_DEVICE_HOST_ID};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::SelectHandler;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu, menu_trigger};
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, ShapeExt as _, Type};
use rune::{El, Icon, Tx, col, el, icon, row, text};

use crate::controls::tx_switch;
use crate::host::{DevicesCommand, DevicesHost, DevicesUiState, RailMenu, ToolsField};

/// Live app-control guard on a device control (`data-live-guard` in React). The erase section and
/// its confirmation are the person's alone: Live must never press them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceLiveGuard(pub &'static str);

/// The nearest `data-live-guard` value on a hit device element or its ancestors.
pub fn picked_live_guard(picked: &rune::Picked) -> Option<&'static str> {
    picked.data::<DeviceLiveGuard>().map(|g| g.0)
}

/// Status snapshot for the accessibility overlay (`AxStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxOverlayStatus {
    pub loading: bool,
    pub count: usize,
    pub error: Option<String>,
}

/// Formats the AX overlay status line (returns `None` when status is `None`, matching `axStatusLabel`).
pub fn ax_status_label(status: Option<&AxOverlayStatus>) -> Option<String> {
    let s = status?;
    if s.loading {
        return Some("Reading the accessibility tree…".to_owned());
    }
    if let Some(e) = s.error.as_deref() {
        return Some(e.to_owned());
    }
    Some(if s.count == 1 { "1 element".to_owned() } else { format!("{} elements", s.count) })
}

/// Widest a hovered element's label may grow, as a share of the screen.
const AX_LABEL_MAX_WIDTH: f64 = 0.6;

/// Where a hovered element's label goes, as shares of the screen (`DeviceAxLabel`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxLabelLayout {
    /// The label hangs under an element at the very top, and sits on top of any other.
    pub below: bool,
    pub left: f64,
    pub top: f64,
    pub max_width: f64,
}

/// Starts the label at the element, but never so far right that a full-width label runs off.
pub fn ax_label_layout(element: &AxRect) -> AxLabelLayout {
    let below = element.y < 0.08;
    AxLabelLayout {
        below,
        left: element.x.clamp(0.0, 1.0 - AX_LABEL_MAX_WIDTH),
        top: if below { element.y + element.height } else { element.y },
        max_width: AX_LABEL_MAX_WIDTH,
    }
}

/// The hovered element's label and role over a `width` × `height` point screen.
pub(crate) fn device_ax_label(
    (name, role): &(String, String),
    shown: &AxRect,
    (width, height): (f32, f32),
    p: &Pal,
    t: &Type,
) -> El {
    let layout = ax_label_layout(shown);
    let name = if name.is_empty() { "Unlabeled" } else { name.as_str() };
    let spoken = if role.is_empty() { name.to_owned() } else { format!("{name} ({role})") };
    let line = t.small.line_height + 2.0 * AX_LABEL_PADDING;
    let top = layout.top as f32 * height - if layout.below { 0.0 } else { line };
    let mut label = row()
        .key("device-ax-label")
        .label(spoken)
        .absolute(layout.left as f32 * width, top.max(0.0))
        .max_w(layout.max_width as f32 * width)
        .px(7.0)
        .py(AX_LABEL_PADDING)
        .gap(6.0)
        .items_center()
        .radius(RADII.menu)
        .fill(p.popover)
        .child(text(name.to_owned()).font(t.small).color(p.text).min_w(0.0).truncate());
    for shadow in p.elevation.popover {
        label = label.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    if !role.is_empty() {
        label = label.child(text(role.clone()).font(t.small).color(p.text2));
    }
    label
}

const AX_LABEL_PADDING: f32 = 2.0;

/// Formats recording elapsed milliseconds as `M:SS` (`formatRecordingElapsed`).
pub fn format_recording_elapsed(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

/// Formats recording elapsed milliseconds for screen readers (`spokenRecordingElapsed`).
pub fn spoken_recording_elapsed(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    let sec_word = if secs == 1 { "second" } else { "seconds" };
    if mins == 0 {
        format!("{secs} {sec_word}")
    } else {
        let min_word = if mins == 1 { "minute" } else { "minutes" };
        format!("{mins} {min_word} {secs} {sec_word}")
    }
}

/// One control of the viewer rail: the device, its host and the look it is drawn with.
pub(crate) struct DeviceTools<'a> {
    pub device: &'a (String, String),
    pub platform: DevicePlatform,
    pub streaming: bool,
    pub p: &'a Pal,
    pub t: &'a Type,
    pub reduced: bool,
}

/// Whether the rail's keys reach the device. The simulator takes them on its stream's input socket; an
/// emulator takes them through the device service, so they work before there is a picture.
pub(crate) fn device_keys_ready(platform: DevicePlatform, streaming: bool) -> bool {
    streaming || platform == DevicePlatform::Android
}

impl DeviceTools<'_> {
    pub fn local(&self) -> bool {
        self.device.0 == LOCAL_DEVICE_HOST_ID
    }

    pub fn noun(&self) -> &'static str {
        if self.platform == DevicePlatform::Android { "emulator" } else { "simulator" }
    }

    pub fn button<H: DevicesHost>(&self, key: &str, label: &str) -> Button<H> {
        Button::<H>::new(key, label).aria_label(label).variant(Variant::Muted).size(Size::Small).reduced(self.reduced)
    }

    pub fn icon_button<H: DevicesHost>(&self, key: &str, label: &str, icon: &'static Icon) -> Button<H> {
        self.button(key, label).variant(Variant::Transparent).icon(icon).icon_only()
    }
}

/// The recording of this chat's device, as the recorder lists it or as the host counts it.
fn active_recording(
    ui: &DevicesUiState,
    (host_id, device_id): &(String, String),
) -> Option<(DeviceRecordingStatus, i64, Option<i64>)> {
    let chat = ui.active_chat_id.as_deref();
    let mine = ui
        .recordings
        .iter()
        .find(|info| Some(info.chat_id.as_str()) == chat && &info.host_id == host_id && &info.device_id == device_id);
    if let Some(info) = mine {
        return matches!(info.status, DeviceRecordingStatus::Recording | DeviceRecordingStatus::Stopping).then_some((
            info.status,
            info.started_at,
            info.stopped_at,
        ));
    }
    let started = ui.recording_started_ms.filter(|_| ui.recording)?;
    Some((DeviceRecordingStatus::Recording, started, None))
}

/// Record, or the running recording's elapsed time and Stop (`DeviceRecordControl`).
pub(crate) fn device_record_control<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> El {
    let (p, t) = (tools.p, tools.t);
    let toggle = {
        let (host_id, device_id) = tools.device.clone();
        move |h: &mut H, tx: &mut Tx| {
            let command = DevicesCommand::ToggleRecording { host_id: host_id.clone(), device_id: device_id.clone() };
            h.on_device_command(command, tx);
        }
    };
    let Some((status, started, stopped)) = active_recording(host.devices_ui(), tools.device) else {
        let minutes = device_recording_max_ms(tools.platform) / 60_000;
        return tools
            .icon_button::<H>("viewer-record", "Record screen", &lucide::VIDEO)
            .disabled(!tools.streaming)
            .on_press(toggle)
            .build(p, t)
            .description(format!("Record screen (up to {minutes} minutes)"));
    };
    let elapsed = stopped.unwrap_or_else(|| host.devices_now_ms()).saturating_sub(started).max(0).unsigned_abs();
    let stopping = status == DeviceRecordingStatus::Stopping;
    let red = p.status(Tone::Red);
    let label = if stopping {
        "Finishing the recording".to_owned()
    } else {
        format!("Stop recording, {} recorded", spoken_recording_elapsed(elapsed))
    };
    tools
        .button::<H>("viewer-record", &format_recording_elapsed(elapsed))
        .aria_label(label)
        .content(
            row()
                .items_center()
                .gap(6.0)
                .child(el().size(8.0, 8.0).circle().fill(red.ink))
                .child(text(format_recording_elapsed(elapsed)).font(t.button).color(red.ink))
                .child(icon(&lucide::SQUARE, 11.0).color(red.ink)),
        )
        .disabled(stopping)
        .on_press(toggle)
        .build(p, t)
        .fill(red.surface)
        .hover_fill(red.surface)
}

/// A rail button that opens a menu.
pub(crate) fn rail_menu_button<H: DevicesHost>(
    host: &H,
    button: Button<H>,
    key: &str,
    which: RailMenu,
    (entries, select): (Vec<MenuEntry>, SelectHandler<H>),
    tools: &DeviceTools<'_>,
) -> El {
    let ui = host.devices_ui();
    let open = ui.rail_menu == Some(which);
    let trigger = button
        .on_press(move |h, _tx| {
            let ui = h.devices_ui_mut();
            ui.rail_menu = if ui.rail_menu == Some(which) { None } else { Some(which) };
            ui.menu_highlight = None;
        })
        .build(tools.p, tools.t);
    let mut group = row().child(menu_trigger(trigger, open));
    if open {
        let handlers = MenuHandlers {
            select: std::rc::Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
                h.devices_ui_mut().rail_menu = None;
                select(h, id, tx);
            }),
            highlight: std::rc::Rc::new(|h: &mut H, row| h.devices_ui_mut().menu_highlight = row),
            dismiss: Box::new(|h: &mut H, _tx| h.devices_ui_mut().rail_menu = None),
        };
        let motion = Motion::new(tools.reduced);
        let menu_key = format!("{key}-menu");
        group =
            group.child(menu::<H>(&menu_key, key, &entries, ui.menu_highlight, handlers, &motion, tools.p, tools.t));
    }
    group
}

/// Screenshot to chat, joined with a menu of both screenshot options (`DeviceScreenshotControl`).
pub(crate) fn device_screenshot_control<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> El {
    let disabled = host.devices_ui().maintenance.in_progress;
    let attach = |(host_id, device_id): &(String, String)| DevicesCommand::AttachScreenshot {
        host_id: host_id.clone(),
        device_id: device_id.clone(),
    };
    let to_chat = attach(tools.device);
    let menu_chat = to_chat.clone();
    let (host_id, device_id) = tools.device.clone();
    let save = DevicesCommand::SaveScreenshot { host_id, device_id, filename: String::new() };
    let mut entries = vec![
        MenuEntry::item(MenuItem::new("chat", "Screenshot to chat").icon(&lucide::CAMERA)),
        MenuEntry::item(MenuItem::new("save", "Save screenshot…").icon(&lucide::DOWNLOAD)),
    ];
    if host.devices_ui().frame_3d_ready {
        entries.push(MenuEntry::item(MenuItem::new("save-framed", "Save framed screenshot…").icon(&lucide::BOX)));
    }
    let select: SelectHandler<H> = std::rc::Rc::new(move |h, id, tx| match id {
        "save-framed" => h.on_save_framed_screenshot(tx),
        "save" => h.on_device_command(save.clone(), tx),
        _ => h.on_device_command(menu_chat.clone(), tx),
    });
    let options = tools
        .icon_button::<H>("viewer-screenshot-options", "Screenshot options", &lucide::CHEVRON_DOWN)
        .disabled(disabled);
    row()
        .key("device-screenshot-control")
        .role("group")
        .label("Screenshot")
        .child(
            tools
                .icon_button::<H>("viewer-screenshot", "Screenshot to chat", &lucide::CAMERA)
                .disabled(disabled)
                .on_press(move |h, tx| h.on_device_command(to_chat.clone(), tx))
                .build(tools.p, tools.t),
        )
        .child(rail_menu_button(
            host,
            options,
            "viewer-screenshot-options",
            RailMenu::Screenshot,
            (entries, select),
            tools,
        ))
}

/// A drawer section with its heading (`ToolsSection`).
pub(crate) fn tools_section(key: &str, title: &str, p: &Pal, t: &Type) -> El {
    col().key(key.to_owned()).role("region").label(title.to_owned()).w_full().gap(6.0).py(10.0).child(
        text(title.to_owned())
            .role("heading")
            .level(3)
            .label(title.to_owned())
            .font(t.small_strong)
            .color(p.text2)
            .mb(2.0),
    )
}

/// A drawer row: its label, then its control (`Row`).
pub(crate) fn tools_row(label: &str, control: El, p: &Pal, t: &Type) -> El {
    row()
        .w_full()
        .min_h(28.0)
        .gap(10.0)
        .items_center()
        .justify_between()
        .child(text(label.to_owned()).font(t.small).color(p.text).min_w(0.0).shrink().wrap())
        .child(control)
}

pub(crate) fn note(copy: impl Into<String>, p: &Pal, t: &Type) -> El {
    text(copy.into()).font(t.small).color(p.text2).w_full().wrap()
}

pub(crate) fn status_note(key: &str, copy: impl Into<String>, p: &Pal, t: &Type) -> El {
    let copy = copy.into();
    note(copy.clone(), p, t).key(key.to_owned()).role("status").label(copy)
}

pub(crate) fn alert_note(key: &str, copy: impl Into<String>, p: &Pal, t: &Type) -> El {
    let copy = copy.into();
    text(copy.clone())
        .key(key.to_owned())
        .role("alert")
        .label(copy)
        .font(t.small)
        .color(p.status(Tone::Red).ink)
        .w_full()
        .wrap()
}

pub(crate) fn field_focus<H: DevicesHost>(host: &H, field: ToolsField, set: fn(&mut H, bool)) -> Focus<H> {
    Focus { focused: host.devices_ui().tools.focused == Some(field), set }
}

pub(crate) fn set_field_focus<H: DevicesHost>(host: &mut H, field: ToolsField, focused: bool) {
    let tools = &mut host.devices_ui_mut().tools;
    if focused {
        tools.focused = Some(field);
    } else if tools.focused == Some(field) {
        tools.focused = None;
    }
}

/// The event log, or an emulator's logcat (`DeviceEventLogSection`).
pub(crate) fn device_event_log_section<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let (host_id, device_id) = tools.device.clone();
    let open = ui.log_open;
    let mut section =
        col().key("device-event-log-section").role("region").label("Event log").w_full().gap(6.0).py(10.0).child(
            tools
                .button::<H>("feat-log", "Event log")
                .variant(Variant::Transparent)
                .content(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(text("Event log").font(t.small_strong).color(p.text2))
                        .child(
                            icon(if open { &lucide::CHEVRON_UP } else { &lucide::CHEVRON_DOWN }, 16.0).color(p.text2),
                        ),
                )
                .padding(0.0)
                .expanded(open)
                .on_press(move |h, tx| {
                    let command = DevicesCommand::ToggleLog { host_id: host_id.clone(), device_id: device_id.clone() };
                    h.on_device_command(command, tx);
                })
                .build(p, t),
        );
    if !open {
        return section;
    }
    let log = &ui.log;
    let entries = log.buffer.entries();
    let paused = log.frozen.is_some();
    let shown = filter_event_log(log.frozen.as_deref().unwrap_or(entries), &ui.log_filter.text);
    let filter = input::<H>(
        "log-filter",
        "Filter events",
        &ui.log_filter,
        |h| &mut h.devices_ui_mut().log_filter,
        "Filter",
        (false, false),
        field_focus(host, ToolsField::LogFilter, |h, on| set_field_focus(h, ToolsField::LogFilter, on)),
        p,
        t,
    );
    let (pause_label, pause_icon) =
        if paused { ("Resume event log", &lucide::PLAY) } else { ("Pause event log", &lucide::PAUSE) };
    let pause = tools
        .icon_button::<H>("log-pause", pause_label, pause_icon)
        .variant(if paused { Variant::Muted } else { Variant::Transparent })
        .pressed(paused)
        .on_press(|h, _tx| {
            let log = &mut h.devices_ui_mut().log;
            log.frozen = if log.frozen.is_some() { None } else { Some(log.buffer.entries().to_vec()) };
        });
    let clear = tools.icon_button::<H>("log-clear", "Clear event log", &lucide::TRASH_2).disabled(entries.is_empty());
    let clear = clear.on_press(|h, tx| {
        let log = &mut h.devices_ui_mut().log;
        log.buffer.clear();
        if let Some(frozen) = &mut log.frozen {
            frozen.clear();
        }
        h.on_device_command(DevicesCommand::ClearLog, tx);
    });
    let copy = tools.icon_button::<H>("log-copy", "Copy events", &lucide::COPY).disabled(shown.is_empty());
    let copy = copy.on_press(|h, tx| {
        let offset = h.devices_utc_offset_ms();
        let ui = h.devices_ui();
        let listed = ui.log.frozen.as_deref().unwrap_or(ui.log.buffer.entries());
        let shown = filter_event_log(listed, &ui.log_filter.text);
        let count = shown.len();
        tx.copy(format_event_log(&shown, offset));
        h.devices_ui_mut().notice =
            Some(if count == 1 { "Copied 1 event.".to_owned() } else { format!("Copied {count} events.") });
    });
    section = section.child(
        row()
            .w_full()
            .gap(4.0)
            .items_center()
            .child(filter.grow(1.0).min_w(0.0))
            .child(pause.build(p, t))
            .child(clear.build(p, t))
            .child(copy.build(p, t)),
    );
    let app = log.only_app.clone().or_else(|| ui.frontmost_app());
    if let Some(app) = app.filter(|_| tools.platform == DevicePlatform::Android) {
        let only = log.only_app.is_some();
        let toggle = |h: &mut H, tx: &mut Tx| {
            let ui = h.devices_ui_mut();
            ui.log.only_app = if ui.log.only_app.is_some() { None } else { ui.frontmost_app() };
            h.on_device_log_app_change(tx);
        };
        let control = tx_switch("log-only-app", "Only the frontmost app", (only, false), toggle, p);
        section = section.child(tools_row(&format!("Only {app}"), control, p, t));
    }
    if let Some(error) = &log.error {
        section = section.child(status_note("log-error", error.clone(), p, t));
    }
    let label = if tools.platform == DevicePlatform::Android { "Emulator logcat" } else { "Simulator events" };
    let mut list = col()
        .key("device-event-log-list")
        .role("log")
        .label(label)
        .focusable(true)
        .w_full()
        .min_h(48.0)
        .max_h(LOG_LIST_HEIGHT)
        .scroll(rune::ScrollSpec::default())
        .px(8.0)
        .py(6.0)
        .radius(RADII.menu)
        .fill(p.well);
    if shown.is_empty() {
        let empty = if ui.log_filter.text.trim().is_empty() { "No events yet." } else { "No matching events." };
        list = list.child(note(empty, p, t));
    }
    let offset = host.devices_utc_offset_ms();
    let line = t.mini.mono().lh(t.mini.size * 1.55);
    // The newest lines are what a following log shows; the rest stay in the buffer for Copy.
    for entry in shown.iter().skip(shown.len().saturating_sub(LOG_LIST_ROWS)) {
        let summary = if entry.summary.is_empty() { &entry.kind } else { &entry.summary };
        list = list.child(
            row()
                .key(format!("log-entry-{}", entry.id))
                .w_full()
                .gap(8.0)
                .child(text(event_log_time(&entry.timestamp, offset)).font(line).color(p.text3))
                .child(text(summary.clone()).font(line).color(p.text).min_w(0.0).grow(1.0).wrap()),
        );
    }
    let last_frozen = log.frozen.as_ref().map(|frozen| frozen.last().map_or(f64::NEG_INFINITY, |entry| entry.id));
    let count = match last_frozen {
        Some(last) => {
            let waiting = entries.iter().filter(|entry| entry.id > last).count();
            let events = if waiting == 1 { "event" } else { "events" };
            format!("Paused. {waiting} new {events} waiting.")
        }
        None => format!("{} of {} events", shown.len(), entries.len()),
    };
    section.child(list).child(status_note("log-count", count, p, t))
}

const LOG_LIST_HEIGHT: f32 = 256.0;
const LOG_LIST_ROWS: usize = 120;

/// The power-feature sections the platform and host support (`DeviceFeatureSections`).
pub(crate) fn device_feature_sections<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> Vec<El> {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let local = tools.local();
    let capabilities = device_feature_capabilities(tools.platform, local);
    let mut sections = Vec::new();
    if capabilities.ax_overlay {
        sections.push(accessibility_section(host, tools));
    }
    if capabilities.clipboard_paste {
        sections.push(clipboard_section(host, tools, &capabilities.clipboard_copy));
    }
    if capabilities.event_log {
        sections.push(device_event_log_section(host, tools));
    }
    if capabilities.erase {
        let device = tools.device.clone();
        let section = tools_section("feat-section-device", "Device", p, t)
            .child(
                tools
                    .button::<H>("feat-erase", "Erase all content and settings…")
                    .icon(&lucide::ERASER)
                    .disabled(ui.maintenance.in_progress)
                    .on_press(move |h, _tx| h.devices_ui_mut().erase_confirm = Some(device.clone()))
                    .build(p, t)
                    .data(DeviceLiveGuard("you")),
            )
            .child(note(
                format!("Returns the {} to a fresh install. It shuts down first if it is running.", tools.noun()),
                p,
                t,
            ))
            .data(DeviceLiveGuard("you"));
        sections.push(section);
    }
    sections
}

fn accessibility_section<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let on = ui.ax_overlay_enabled;
    let (host_id, device_id) = tools.device.clone();
    let toggle = move |h: &mut H, tx: &mut Tx| {
        if on {
            h.devices_ui_mut().ax_status = None;
        }
        let (host_id, device_id) = (host_id.clone(), device_id.clone());
        h.on_device_command(DevicesCommand::SetAxOverlay { host_id, device_id, enabled: !on }, tx);
    };
    let overlay = tx_switch("feat-ax-overlay", "Overlay element frames", (on, false), toggle, p);
    let mut controls = row().gap(4.0).items_center();
    if on && !tools.local() {
        controls = controls.child(
            tools
                .icon_button::<H>("feat-ax-refresh", "Read element frames again", &lucide::REFRESH_CW)
                .on_press(|h, tx| h.on_device_ax_refresh(tx))
                .build(p, t),
        );
    }
    let section = tools_section("feat-section-ax", "Accessibility", p, t).child(tools_row(
        "Overlay element frames",
        controls.child(overlay),
        p,
        t,
    ));
    section.child(match ax_status_label(ui.ax_status.as_ref()).filter(|_| on) {
        Some(status) => status_note("feat-ax-status", status, p, t),
        None => note("Hover the screen to see an element's label and role. Frames show on the flat screen.", p, t),
    })
}

fn clipboard_section<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>, copy: &DeviceFeatureAvailability) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let busy = !tools.streaming || ui.maintenance.in_progress;
    let device = tools.device.clone();
    let (host_id, device_id) = tools.device.clone();
    let paste = tools
        .button::<H>("feat-paste", "Paste to device")
        .icon(&lucide::CLIPBOARD_PASTE)
        .disabled(busy || !ui.input_connected)
        .on_press(move |_h, tx| paste_clipboard_to_device::<H>(&device, tx));
    let copy_button = tools
        .button::<H>("feat-copy", "Copy from device")
        .icon(&lucide::CLIPBOARD_COPY)
        .disabled(busy || !copy.is_available())
        .on_press(move |h, tx| {
            let command = DevicesCommand::CopyText { host_id: host_id.clone(), device_id: device_id.clone() };
            h.on_device_command(command, tx);
        })
        .build(p, t);
    let copy_button = match copy.reason() {
        Some(reason) => copy_button.description(reason.to_owned()),
        None => copy_button,
    };
    let limits = if tools.platform == DevicePlatform::Android {
        "Text only, up to 64 KB, typed into the focused field. Cmd+V on the screen does the same."
    } else {
        "Text only, up to 64 KB. Cmd+V on the screen pastes into the focused field."
    };
    let mut section = tools_section("feat-section-clipboard", "Clipboard", p, t)
        .child(row().w_full().gap(6.0).flex_wrap().child(paste.build(p, t)).child(copy_button))
        .child(note(limits, p, t));
    if let Some(reason) = copy.reason() {
        section = section.child(note(reason, p, t).key("feat-copy-reason"));
    }
    section
}

/// Reads the Mac clipboard's text and pastes it into the device's focused field.
pub(crate) fn paste_clipboard_to_device<H: DevicesHost>(device: &(String, String), tx: &mut Tx) {
    let (host_id, device_id) = device.clone();
    tx.read_clipboard(move |h: &mut H, content, tx| {
        let text = content.text().to_owned();
        if text.is_empty() {
            h.devices_ui_mut().notice = Some("The clipboard has no text to paste.".to_owned());
            return;
        }
        h.on_device_command(DevicesCommand::PasteText { host_id, device_id, text }, tx);
    });
}

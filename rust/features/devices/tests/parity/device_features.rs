//! port-of: renderer/components/device-features.test.tsx
//!
//! The power-feature sections, the log, the hovered label and the rail controls are only drawn
//! inside the viewer, so every case renders the whole Devices panel with a device open.

use aiden_devices::client::{AxNode, AxRect};
use aiden_devices::shared::DeviceRecordingInfo;
use aiden_devices::shared::device_features::DeviceRecordingStatus;
use aiden_devices::shared::devices::{DevicePlatform, DeviceSettings, DeviceSummary};
use aiden_feature_devices::{
    AxOverlayStatus, DevicesCommand, ax_label_layout, ax_status_label, format_recording_elapsed,
    spoken_recording_elapsed,
};
use pretty_assertions::assert_eq;

use crate::{CHAT, Page, TestHost, iphone, pixel, session};

const PEER: &str = "peer-mac";

fn on_host(host_id: &str, device: DeviceSummary) -> DeviceSummary {
    DeviceSummary { host_id: host_id.to_owned(), ..device }
}

fn drawer(device: DeviceSummary, change: impl FnOnce(&mut TestHost)) -> Page {
    let mut host = TestHost::viewing(device);
    host.ui.tools_drawer_open = true;
    change(&mut host);
    Page::viewer(host, Some(DeviceSettings::default()))
}

fn keep(_: &mut TestHost) {}

/// ts: this Mac's simulator gets the overlay switch, clipboard, event log, and erase in the drawer
#[test]
fn this_macs_simulator_gets_the_overlay_switch_clipboard_event_log_and_erase_in_the_drawer() {
    let mut page = drawer(iphone(), keep);
    for title in ["Accessibility", "Clipboard", "Device"] {
        assert!(page.role("heading", title).is_some(), "{title}");
    }
    assert!(!page.switch("Overlay element frames").on());
    assert!(page.line("Paste to device").is_some());
    assert!(page.line("Copy from device").is_some());
    assert!(page.button("Event log").is("collapsed"));
    assert!(page.line("Erase all content and settings…").is_some());

    page.click("feat-ax-overlay");
    page.click("feat-copy");
    page.click("feat-log");
    let (host_id, device_id) = ("local".to_owned(), "UDID-1".to_owned());
    let overlay =
        DevicesCommand::SetAxOverlay { host_id: host_id.clone(), device_id: device_id.clone(), enabled: true };
    let copy = DevicesCommand::CopyText { host_id: host_id.clone(), device_id: device_id.clone() };
    assert_eq!(page.host().commands, [overlay, copy, DevicesCommand::ToggleLog { host_id, device_id }]);
    // Erasing asks first.
    page.click("feat-erase");
    assert_eq!(page.host().ui.erase_confirm, Some(("local".to_owned(), "UDID-1".to_owned())));
    assert_eq!(page.host().commands.len(), 3);
}

/// ts: a paired Mac's simulator offers only what works through the relay
#[test]
fn a_paired_macs_simulator_offers_only_what_works_through_the_relay() {
    let page = drawer(on_host(PEER, iphone()), |host| {
        host.ui.ax_overlay_enabled = true;
        host.ui.ax_status = Some(AxOverlayStatus { loading: false, count: 3, error: None });
    });
    assert!(page.switch("Overlay element frames").on());
    assert!(page.has("Read element frames again"));
    assert!(page.role("status", "3 elements").is_some());
    assert!(page.has("Event log"));
    assert!(!page.shows("Paste to device"));
    assert!(!page.shows("Erase all content"));
}

/// ts: paste needs a connected input socket
#[test]
fn paste_needs_a_connected_input_socket() {
    let offline = drawer(iphone(), |host| host.ui.input_connected = false);
    assert!(offline.button("Paste to device").disabled());
    assert!(!drawer(iphone(), keep).button("Paste to device").disabled());
}

/// ts: overlay status reads as loading, a count, or the helper's error
#[test]
fn overlay_status_reads_as_loading_a_count_or_the_helpers_error() {
    let label = |loading, count, error: Option<&str>| {
        ax_status_label(Some(&AxOverlayStatus { loading, count, error: error.map(str::to_owned) }))
    };
    assert_eq!(ax_status_label(None), None);
    assert_eq!(label(true, 0, None).as_deref(), Some("Reading the accessibility tree…"));
    assert_eq!(label(false, 1, None).as_deref(), Some("1 element"));
    assert_eq!(label(false, 0, Some("Accessibility is off")).as_deref(), Some("Accessibility is off"));
}

fn element(label: &str, role: &str, frame: [f64; 4]) -> AxNode {
    let [x, y, width, height] = frame;
    AxNode { id: "a".to_owned(), label: label.to_owned(), role: role.to_owned(), frame: AxRect { x, y, width, height } }
}

fn hovering(node: AxNode) -> Page {
    let mut host = TestHost::viewing(iphone());
    host.ui.ax_overlay_enabled = true;
    host.ui.ax_hover = Some((node.label.clone(), node.role.clone()));
    host.ui.ax_hover_frame = Some(node.frame);
    host.ax = vec![node];
    Page::viewer(host, None)
}

/// The screen's and the hovered label's rects.
fn label_rects(page: &Page) -> ([f32; 4], [f32; 4]) {
    let rect = |key: &str| page.h.by_key(key).unwrap_or_else(|| panic!("no {key}")).info.rect;
    (rect("devices-viewer-screen"), rect("device-ax-label"))
}

/// ts: the hovered element shows its label and role, or says it is unlabeled
#[test]
fn the_hovered_element_shows_its_label_and_role_or_says_it_is_unlabeled() {
    let page = hovering(element("General", "Button", [0.1, 0.5, 0.2, 0.05]));
    assert!(page.line("General").is_some());
    assert!(page.line("Button").is_some());
    let (screen, label) = label_rects(&page);
    let element_top = screen[1] + 0.5 * screen[3];
    assert!((label[1] + label[3] - element_top).abs() < 2.0, "the label sits on top of its element");

    let top = hovering(element("", "", [0.0, 0.0, 1.0, 0.04]));
    assert!(top.line("Unlabeled").is_some());
    let (screen, label) = label_rects(&top);
    assert!((label[1] - (screen[1] + 0.04 * screen[3])).abs() < 2.0, "the label hangs under an element at the top");
}

/// ts: a hovered label near the right edge stays inside the screen however wide it grows
#[test]
fn a_hovered_label_near_the_right_edge_stays_inside_the_screen_however_wide_it_grows() {
    // On a real simulator, Settings' label in the last icon column was cut off by the screen edge.
    for x in [0.0, 0.3, 0.55, 0.77, 0.95] {
        let layout = ax_label_layout(&AxRect { x, y: 0.4, width: 0.04, height: 0.05 });
        assert!(layout.max_width > 0.0, "x={x} has a bounded width");
        assert!(layout.left + layout.max_width <= 1.0, "x={x}: {} + {} overflows", layout.left, layout.max_width);
        assert!(layout.left <= x, "x={x}: the label starts at or before its element");
        let wide = "Settings and everything else that this very long label wants to say about itself";
        let (screen, label) = label_rects(&hovering(element(wide, "Button", [x, 0.4, 0.04, 0.05])));
        assert!(label[0] >= screen[0] - 0.5 && label[0] + label[2] <= screen[0] + screen[2] + 0.5, "x={x}");
    }
}

/// ts: an open event log offers filter, pause, clear, and copy around a labelled log
#[test]
fn an_open_event_log_offers_filter_pause_clear_and_copy_around_a_labelled_log() {
    let mut page = drawer(iphone(), |host| host.ui.log_open = true);
    for name in ["Filter events", "Pause event log", "Clear event log", "Copy events"] {
        assert!(page.has(name), "{name}");
    }
    assert!(page.role("log", "Simulator events").is_some());
    assert!(page.line("No events yet.").is_some());
    assert!(page.button("Event log").is("expanded"));
    page.click("log-pause");
    assert!(page.has("Resume event log"));
}

/// ts: the screenshot control joins the chat action with a menu of both options
#[test]
fn the_screenshot_control_joins_the_chat_action_with_a_menu_of_both_options() {
    let mut page = drawer(iphone(), keep);
    assert!(page.role("group", "Screenshot").is_some());
    assert!(page.has("Screenshot to chat"));
    let options = page.button("Screenshot options");
    assert!(options.is("collapsed"), "{options:?}");
    page.click("viewer-screenshot-options");
    let items: Vec<String> = page.roles("menuitem").into_iter().map(|item| item.name).collect();
    assert_eq!(items, ["Screenshot to chat", "Save screenshot…"]);
}

fn recording(status: DeviceRecordingStatus, stopped_at: Option<i64>) -> DeviceRecordingInfo {
    DeviceRecordingInfo {
        id: "recording-0001".to_owned(),
        chat_id: CHAT.to_owned(),
        platform: DevicePlatform::Ios,
        host_id: "local".to_owned(),
        device_id: "UDID-1".to_owned(),
        status,
        started_at: 10_000,
        ends_by: 610_000,
        stopped_at,
        reason: None,
        error: None,
    }
}

/// ts: the record control shows elapsed time while recording and a plain action otherwise
#[test]
fn the_record_control_shows_elapsed_time_while_recording_and_a_plain_action_otherwise() {
    let live = drawer(iphone(), |host| {
        host.now_ms = 75_000;
        host.ui.recordings = vec![recording(DeviceRecordingStatus::Recording, None)];
    });
    assert!(live.has("Stop recording, 1 minute 5 seconds recorded"));
    assert!(live.line("1:05").is_some());
    let other_chat = drawer(iphone(), |host| {
        host.ui.active_chat_id = Some("chat-2".to_owned());
        host.state.as_mut().unwrap().sessions = vec![session("chat-2", "local", "UDID-1")];
        host.ui.recordings = vec![recording(DeviceRecordingStatus::Recording, None)];
    });
    assert!(other_chat.has("Record screen"));
    let stopping = drawer(iphone(), |host| {
        host.ui.recordings = vec![recording(DeviceRecordingStatus::Stopping, Some(20_000))];
    });
    assert!(stopping.button("Finishing the recording").disabled());
    assert!(stopping.line("0:10").is_some());

    assert_eq!(format_recording_elapsed(599_999), "9:59");
    assert_eq!(spoken_recording_elapsed(1_000), "1 second");
    assert_eq!(spoken_recording_elapsed(120_000), "2 minutes 0 seconds");
}

fn rail(device: DeviceSummary) -> Page {
    Page::viewer(TestHost::viewing(device), None)
}

/// ts: the viewer rail offers screenshot options and recording, and a paired Mac's has no recording
#[test]
fn the_viewer_rail_offers_screenshot_options_and_recording_and_a_paired_macs_has_no_recording() {
    let local = rail(iphone());
    assert!(local.has("Screenshot options"));
    assert!(local.has("Record screen"));
    assert!(!rail(on_host(PEER, iphone())).has("Record screen"));
}

/// ts: this Mac's emulator gets the overlay, paste, logcat, and erase, with Copy from device disabled and explained
#[test]
fn this_macs_emulator_gets_the_overlay_paste_logcat_and_erase_with_copy_disabled_and_explained() {
    let page = drawer(pixel(), keep);
    for title in ["Accessibility", "Clipboard", "Device"] {
        assert!(page.role("heading", title).is_some(), "{title}");
    }
    assert!(page.has("Overlay element frames"));
    assert!(page.has("Event log"));
    assert!(page.line("Erase all content and settings…").is_some());
    let copy = page.button("Copy from device");
    assert!(copy.disabled());
    assert_eq!(copy.description, "Android Emulators do not let adb read their clipboard.");
    assert!(page.line("Android Emulators do not let adb read their clipboard.").is_some());
    assert!(page.shows("typed into the focused field"));
}

/// ts: a paired Mac's emulator offers only the overlay and logcat
#[test]
fn a_paired_macs_emulator_offers_only_the_overlay_and_logcat() {
    let page = drawer(on_host(PEER, pixel()), keep);
    assert!(page.has("Overlay element frames"));
    assert!(page.has("Event log"));
    for absent in ["Paste to device", "Copy from device", "Erase all content"] {
        assert!(!page.shows(absent), "{absent}");
    }
}

/// ts: an emulator's open log is labelled as logcat and can follow only the frontmost app
#[test]
fn an_emulators_open_log_is_labelled_as_logcat_and_can_follow_only_the_frontmost_app() {
    let mut page = drawer(pixel(), |host| {
        host.ui.log_open = true;
        host.ui.foreground_app = Some("com.example.shop".to_owned());
    });
    assert!(page.role("log", "Emulator logcat").is_some());
    assert!(page.line("Only com.example.shop").is_some());
    page.click("log-only-app");
    assert!(page.switch("Only the frontmost app").on());
    assert_eq!(page.host().ui.log.only_app.as_deref(), Some("com.example.shop"));
    let unknown_app = drawer(pixel(), |host| host.ui.log_open = true);
    assert!(!unknown_app.shows("Only the frontmost app"));
}

/// ts: an emulator's rail offers recording capped at three minutes; a paired Mac's has none
#[test]
fn an_emulators_rail_offers_recording_capped_at_three_minutes_a_paired_macs_has_none() {
    let local = rail(pixel());
    assert!(local.has("Screenshot options"));
    assert_eq!(local.button("Record screen").description, "Record screen (up to 3 minutes)");
    assert!(!rail(on_host(PEER, pixel())).has("Record screen"));
}

/// Not in the TS suite: a host that has not connected the typed actions shows no drawer, so no
/// control does nothing.
#[test]
fn a_host_without_the_typed_actions_shows_no_dead_controls() {
    let mut host = TestHost::viewing(iphone());
    host.ui.tools_drawer_open = true;
    host.tools_connected = false;
    let page = Page::panel(host);
    assert!(page.at("device-tools-drawer").is_none());
    assert!(!page.has("Text size"));
    assert!(page.has("Home"), "what the input socket can do stays");
}

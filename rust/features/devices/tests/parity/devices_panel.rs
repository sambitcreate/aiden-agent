//! port-of: renderer/components/devices-panel.test.tsx

use aiden_devices::client::device_tab_key;
use aiden_devices::shared::devices::{
    DeviceHostInfo, DeviceHostKind, DeviceHostStatus, DeviceKind, DevicePlatform, DevicePlatformAvailability,
    DeviceServiceState, DeviceSettings, DeviceSummary,
};
use aiden_feature_devices::{DevicesCommand, Viewer3dInput, ViewerStreamStatus, device_status_label};
use pretty_assertions::assert_eq;
use rune::{GesturePhase, MagnifyEvent, WheelEvent};

use crate::{CHAT, Page, TestHost, host_info, iphone, pixel, service_state, session, this_mac};

fn ipad() -> DeviceSummary {
    DeviceSummary {
        id: "UDID-2".to_owned(),
        name: "iPad Air".to_owned(),
        booted: false,
        kind: DeviceKind::Ipad,
        ..iphone()
    }
}

fn view(state: DeviceServiceState) -> Page {
    Page::panel(TestHost::with_state(state))
}

fn ready(devices: Vec<DeviceSummary>) -> DeviceServiceState {
    DeviceServiceState { devices, ..service_state(DeviceHostStatus::Ready) }
}

/// ts: the stateful panel renders a checking state before any IPC answers
#[test]
fn the_stateful_panel_renders_a_checking_state_before_any_ipc_answers() {
    let page = Page::panel(TestHost::default());
    assert!(page.status("Checking simulator setup"));
    assert!(page.role("region", "Simulators").is_some());
}

/// ts: a failed first state read stops the checking spinner and offers Try again
#[test]
fn a_failed_first_state_read_stops_the_checking_spinner_and_offers_try_again() {
    let mut host = TestHost::default();
    host.ui.load_error = Some("Device service is not running.".to_owned());
    let mut page = Page::panel(host);
    assert!(!page.shows("Checking simulator setup"));
    assert!(page.shows("Couldn’t check simulator setup"));
    assert!(page.alerts("Device service is not running."));
    assert!(page.has("Try again"));
    page.click("devices-retry-load");
    assert_eq!(page.host().commands, [DevicesCommand::Refresh]);
}

/// ts: consent explains npm and the node-datachannel prebuilt download before setup
#[test]
fn consent_explains_npm_and_the_node_datachannel_prebuilt_download_before_setup() {
    let mut page = view(service_state(DeviceHostStatus::NeedsConsent));
    for copy in ["iOS Simulator", "Xcode", "from npm", "node-datachannel download its prebuilt native binary"] {
        assert!(page.shows(copy), "{copy}");
    }
    assert!(page.role("region", "Simulators").is_some());
    page.assert_no_coloured_borders();
    assert!(!page.button("Set up simulator streaming").disabled());
    page.click("devices-enable-consent");
    assert_eq!(page.host().commands, [DevicesCommand::SetEnabled { enabled: true }]);
    assert!(view(service_state(DeviceHostStatus::Disabled)).button("Set up simulator streaming").disabled());
}

/// The drawn size of the line that starts with `copy`.
fn line_size(page: &Page, copy: &str) -> (f32, f32) {
    let line = page.h.elements().into_iter().find(|e| e.text.as_deref().is_some_and(|t| t.starts_with(copy)));
    let [_, _, width, height] = line.unwrap_or_else(|| panic!("no line starts with {copy:?}")).rect;
    (width, height)
}

/// ts: compact panels keep explanations for assistive technology
#[test]
fn compact_panels_keep_explanations_for_assistive_technology() {
    let mut host = TestHost::with_state(service_state(DeviceHostStatus::NeedsConsent));
    host.ui.compact = true;
    let page = Page::panel(host);
    let copy = "Watch and control iOS Simulators from Xcode and Android Emulators";
    assert!(page.shows(copy));
    assert_eq!(line_size(&page, copy), (1.0, 1.0), "read, not drawn");
}

/// ts: installing, starting, stopped, unavailable, and error each render their own state
#[test]
fn installing_starting_stopped_unavailable_and_error_each_render_their_own_state() {
    let mut state = service_state(DeviceHostStatus::Installing);
    state.host_statuses.get_mut("local").unwrap().detail = Some("expo-device-hub@0.12.0".to_owned());
    let installing = view(state);
    assert!(installing.shows("Installing simulator helpers"));
    assert!(installing.status("expo-device-hub@0.12.0"));
    assert!(view(service_state(DeviceHostStatus::Starting)).shows("Starting simulator helpers"));
    assert!(view(service_state(DeviceHostStatus::Stopped)).has("Start"));
    let mut state = service_state(DeviceHostStatus::Unavailable);
    state.unavailable_reason = Some("Install Xcode first.".to_owned());
    let unavailable = view(state);
    for copy in ["Simulators unavailable", "Install Xcode first.", "Try again"] {
        assert!(unavailable.shows(copy), "{copy}");
    }
    let mut host = TestHost::with_state(service_state(DeviceHostStatus::Error));
    host.ui.maintenance.last_error = Some("The device hub exited.".to_owned());
    assert!(Page::panel(host).alerts("The device hub exited."));
}

/// ts: the ready list offers Open or Boot & open, and needs an active chat
#[test]
fn the_ready_list_offers_open_or_boot_and_open_and_needs_an_active_chat() {
    let mut page = view(ready(vec![iphone(), ipad()]));
    assert!(page.shows("iPhone 17 Pro"));
    assert!(page.shows("iOS 27.0 · Booted"));
    assert!(page.has("Open iPhone 17 Pro"));
    assert!(page.has("Boot and open iPad Air"));
    assert!(page.line("Boot & open").is_some());
    assert!(page.has("Refresh simulators"));
    page.click("open-local-UDID-2");
    let open = DevicesCommand::OpenDevice { host_id: "local".to_owned(), device_id: "UDID-2".to_owned() };
    assert_eq!(page.host().commands, [open]);

    let mut host = TestHost::with_state(ready(vec![iphone()]));
    host.ui.active_chat_id = None;
    let no_chat = Page::panel(host);
    assert!(no_chat.shows("Open a chat to attach a simulator"));
    assert!(no_chat.button("Open iPhone 17 Pro").disabled());
    assert!(view(ready(Vec::new())).shows("No iOS simulators found"));
}

/// ts: agent access is an explicit, labelled switch that discloses the npm install
#[test]
fn agent_access_is_an_explicit_labelled_switch_that_discloses_the_npm_install() {
    let mut off = view(ready(vec![iphone()]));
    assert!(off.line("Let Aiden use simulators").is_some());
    assert!(!off.switch("Let Aiden use simulators").on());
    assert!(off.shows("installs agent-device from npm"));
    off.click("devices-agent-access");
    assert_eq!(off.host().commands, [DevicesCommand::SetAgentAccess { enabled: true }]);
    let mut state = ready(vec![iphone()]);
    state.consent.agent_access = true;
    let mut host = TestHost::with_state(state);
    host.ui.maintenance.in_progress = true;
    let on = Page::panel(host).switch("Let Aiden use simulators");
    assert!(on.on());
    assert!(on.disabled());
    let mut host = TestHost::with_state(ready(Vec::new()));
    host.ui.compact = true;
    assert_eq!(line_size(&Page::panel(host), "In chats, Aiden can open"), (1.0, 1.0), "read, not drawn");
}

fn peer_phone() -> DeviceSummary {
    DeviceSummary { host_id: "peer:studio".to_owned(), name: "iPhone 17".to_owned(), ..iphone() }
}

fn peer(id: &str, name: &str, status: DeviceHostStatus) -> DeviceHostInfo {
    host_info(id, DeviceHostKind::Peer, name, status)
}

/// ts: a lone Mac keeps the flat list while paired Macs group devices by host
#[test]
fn a_lone_mac_keeps_the_flat_list_while_paired_macs_group_devices_by_host() {
    let groups = |page: &Page| {
        page.spoken().into_iter().filter(|node| node.role == "region" && node.key.starts_with("devices-host-")).count()
    };
    assert_eq!(groups(&view(ready(vec![iphone()]))), 0);
    let mut state = ready(vec![iphone(), peer_phone()]);
    state.hosts = vec![
        this_mac(DeviceHostStatus::Ready),
        peer("peer:studio", "Studio", DeviceHostStatus::Ready),
        DeviceHostInfo {
            detail: Some("Could not reach Laptop.".to_owned()),
            ..peer("peer:laptop", "Laptop", DeviceHostStatus::Unavailable)
        },
    ];
    let grouped = view(state);
    assert_eq!(groups(&grouped), 3);
    let top = |name: &str| grouped.line(name).expect(name).info.rect[1];
    assert!(top("This Mac") < top("Studio"), "this Mac is listed first");
    assert_eq!(grouped.at("devices-host-peer:studio").expect("Studio's group").name, "Studio");
    assert!(grouped.has("Open iPhone 17"));
    assert!(grouped.shows("Could not reach Laptop."));
    let retries = grouped.roles("button").iter().filter(|button| button.name.contains("Try again")).count();
    assert_eq!(retries, 1, "only the unreachable Mac offers a retry");
    grouped.assert_no_coloured_borders();
}

/// ts: sharing with paired Macs is a labelled switch shown only while this Mac is ready
#[test]
fn sharing_with_paired_macs_is_a_labelled_switch_shown_only_while_this_mac_is_ready() {
    let mut state = ready(Vec::new());
    state.consent.peer_sharing = true;
    let page = view(state);
    assert!(page.line("Share with paired Macs").is_some());
    assert!(page.switch("Share with paired Macs").on());
    assert!(page.shows("Turning this off disconnects them"));
    assert!(!view(service_state(DeviceHostStatus::Stopped)).shows("Share with paired Macs"));
}

/// ts: a ready paired Mac keeps the list usable when this Mac's helpers are unavailable
#[test]
fn a_ready_paired_mac_keeps_the_list_usable_when_this_macs_helpers_are_unavailable() {
    let mut state = service_state(DeviceHostStatus::Unavailable);
    state.devices = vec![peer_phone()];
    state.hosts = vec![
        DeviceHostInfo {
            detail: Some("Xcode is not installed.".to_owned()),
            ..this_mac(DeviceHostStatus::Unavailable)
        },
        peer("peer:studio", "Studio", DeviceHostStatus::Ready),
    ];
    let page = view(state.clone());
    assert!(page.has("Open iPhone 17"));
    assert!(page.shows("Xcode is not installed."));
    assert!(!page.shows("Share with paired Macs"));
    // Without streaming consent nothing from a peer is shown.
    state.consent.streaming = false;
    assert!(!view(state).shows("Open iPhone 17"));
}

const SCREEN: &str = "devices-viewer-screen";

/// ts: an open session for this chat renders the viewer, other chats see the list
#[test]
fn an_open_session_for_this_chat_renders_the_viewer_other_chats_see_the_list() {
    let mut state = ready(vec![iphone()]);
    state.sessions = vec![session(CHAT, "local", "UDID-1")];
    let mut page = view(state);
    assert!(page.at(SCREEN).is_some());
    page.update(|host| host.ui.active_chat_id = Some("chat-2".to_owned()));
    assert!(page.at(SCREEN).is_none());
    assert!(page.has("Open iPhone 17 Pro"));
}

/// ts: each device tab shows its own session, and no selection shows the picker
#[test]
fn each_device_tab_shows_its_own_session_and_no_selection_shows_the_picker() {
    let mut state = ready(vec![iphone(), ipad()]);
    state.sessions = vec![session(CHAT, "local", "UDID-1"), session(CHAT, "local", "UDID-2")];
    let mut page = Page::panel(TestHost::with_state(state));
    let shown = |page: &Page| page.at("devices-viewer").map(|viewer| viewer.name);
    // The tabs stand in the window's own strip; the panel gets the chosen one.
    let choose = |page: &mut Page, device: Option<&str>| {
        let tab = device.map(|id| device_tab_key("local", id));
        page.update(|host| {
            host.ui.selected_session = device.map(|id| ("local".to_owned(), id.to_owned()));
            host.ui.workspace.update_tabs(CHAT, |tabs| match tab {
                Some(tab) => tabs.select(&tab),
                None => tabs.open_picker(),
            });
        });
    };
    choose(&mut page, Some("UDID-2"));
    assert_eq!(shown(&page).as_deref(), Some("iPad Air"));
    choose(&mut page, Some("UDID-1"));
    assert_eq!(shown(&page).as_deref(), Some("iPhone 17 Pro"));
    choose(&mut page, None);
    assert_eq!(shown(&page), None);
    assert!(page.has("Boot and open iPad Air"));
    // A tab whose session already ended falls back to the picker rather than another device.
    page.update(|host| host.ui.selected_session = Some(("local".to_owned(), "GONE".to_owned())));
    assert_eq!(shown(&page), None);
}

/// ts: a floating device's tab offers Dock instead of a second stream
#[test]
fn a_floating_devices_tab_offers_dock_instead_of_a_second_stream() {
    let mut host = TestHost::viewing(iphone());
    let target = ("local".to_owned(), "UDID-1".to_owned());
    host.ui.floating_session = Some(target.clone());
    let mut page = Page::panel(host);
    assert!(page.shows("iPhone 17 Pro is floating over the chat"));
    assert!(page.has("Dock in this tab"));
    assert!(page.at(SCREEN).is_none());
    page.click("devices-dock-btn");
    assert_eq!(page.host().commands, [DevicesCommand::DockSession { host_id: target.0, device_id: target.1 }]);
}

/// ts: the viewer rail offers Float over chat only where the device can float
#[test]
fn the_viewer_rail_offers_float_over_chat_only_where_the_device_can_float() {
    let mut host = TestHost::viewing(iphone());
    host.ui.can_float = true;
    let mut page = Page::panel(host);
    assert!(page.has("Float over chat"));
    page.update(|host| host.ui.can_float = false);
    assert!(!page.has("Float over chat"));
}

/// The screen's drawn width over its height.
fn aspect(page: &Page) -> f32 {
    let [_, _, width, height] = page.h.by_key(SCREEN).expect("the screen").info.rect;
    width / height
}

/// ts: the viewer shell labels every control and exposes a focusable screen
#[test]
fn the_viewer_shell_labels_every_control_and_exposes_a_focusable_screen() {
    let page = Page::viewer(TestHost::viewing(iphone()), Some(DeviceSettings::default()));
    for name in [
        "Home",
        "Lock",
        "Rotate",
        "Switch to dark appearance",
        "Text size",
        "Screenshot to chat",
        "Device tools",
        "Shut down simulator",
        "Close simulator",
    ] {
        assert!(page.has(name), "{name}");
    }
    assert!(page.role("toolbar", "Simulator controls").is_some());
    let screen = page.h.by_key(SCREEN).expect("the screen");
    assert_eq!((screen.info.role, screen.info.focusable), ("group", true));
    assert!(page.at("device-viewer-status").expect("the status").is("live-polite"));
    assert!((aspect(&page) - 390.0 / 844.0).abs() < 0.01, "{}", aspect(&page));
}

/// ts: an active viewer shows the flat screen until a frame proves the stream can be framed in 3D
#[test]
fn an_active_viewer_shows_the_flat_screen_until_a_frame_proves_the_stream_can_be_framed_in_3d() {
    let mut page = Page::panel(TestHost::viewing(iphone()));
    let flat = "iPhone 17 Pro screen. Click or drag to touch; type to send keys while focused.";
    assert_eq!(page.at(SCREEN).expect("the flat screen").name, flat);
    // The preference is 3D, but nothing is framed before there is a picture to frame.
    assert!(page.button("3D view").on());
    assert!(!page.button("Flat view").on());
    assert!(!page.has("Restore 3D view"));
    page.update(|host| host.ui.frame_3d_ready = true);
    assert!(page.at(SCREEN).expect("the 3D view").name.starts_with("iPhone 17 Pro in 3D. Drag the screen to touch"));
    assert!(page.has("Restore 3D view"));
}

/// A stream the 3D view cannot draw keeps the button focusable and says why.
#[test]
fn a_blocked_3d_view_stays_reachable_and_says_why() {
    let mut host = TestHost::viewing(iphone());
    host.ui.frame_blocker = Some(aiden_devices::device_3d::FrameBlocker::Mjpeg);
    let page = Page::panel(host);
    let button = page.button("3D view");
    assert!(!button.on() && button.disabled());
    assert_eq!(button.description, "3D view unavailable with the compatibility stream");
    assert!(page.h.by_key("viewer-mode-3d").expect("the button").info.focusable);
    assert!(page.button("Flat view").on());
}

/// Pointer, swipe and pinch over the 3D view reach the host in surface and DOM units.
#[test]
fn the_3d_view_hands_its_gestures_to_the_host() {
    let mut host = TestHost::viewing(iphone());
    host.ui.frame_3d_ready = true;
    let mut page = Page::panel(host);
    let [x, y, w, h] = page.h.by_key(SCREEN).expect("the 3D view").info.rect;
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    page.h.rt.wheel_event(WheelEvent::new(6.0, -10.0).at(cx, cy).phase(GesturePhase::Moved));
    page.h.rt.wheel_event(WheelEvent::new(0.0, 0.0).at(cx, cy).phase(GesturePhase::Ended));
    page.h.rt.magnify_event(MagnifyEvent::new(0.5).at(cx, cy).phase(GesturePhase::Ended));
    page.settle();
    let sent = &page.host().viewer_3d;
    assert!(
        matches!(sent[0], Viewer3dInput::Wheel { delta: (dx, dy), momentum: false, .. } if dx == -6.0 && dy == 10.0),
        "{sent:?}"
    );
    assert_eq!(sent[1], Viewer3dInput::ScrollEnd);
    assert!(
        matches!(sent[2], Viewer3dInput::Pinch { log_scale, .. } if (log_scale - 1.5_f64.ln()).abs() < 1e-6),
        "{sent:?}"
    );
    assert_eq!(sent[3], Viewer3dInput::PinchEnd);
}

/// ts: viewer status labels
#[test]
fn viewer_status_labels() {
    assert_eq!(device_status_label(ViewerStreamStatus::Connecting, false), "Connecting…");
    assert_eq!(device_status_label(ViewerStreamStatus::Live, true), "Live");
    assert_eq!(device_status_label(ViewerStreamStatus::Live, false), "Live, input reconnecting…");
    assert_eq!(device_status_label(ViewerStreamStatus::Offline, false), "Disconnected");
}

fn platform(platform: DevicePlatform, reason: Option<&str>) -> DevicePlatformAvailability {
    DevicePlatformAvailability { platform, available: reason.is_none(), reason: reason.map(str::to_owned) }
}

fn with_platforms(devices: Vec<DeviceSummary>, ios: Option<&str>, android: Option<&str>) -> Page {
    let mut state = ready(devices);
    let platforms = vec![platform(DevicePlatform::Ios, ios), platform(DevicePlatform::Android, android)];
    state.hosts = vec![DeviceHostInfo { platforms: Some(platforms), ..this_mac(DeviceHostStatus::Ready) }];
    view(state)
}

/// ts: this Mac lists iOS Simulators and Android Emulators in their own sections
#[test]
fn this_mac_lists_ios_simulators_and_android_emulators_in_their_own_sections() {
    let fold =
        DeviceSummary { id: "Pixel_Fold_API_35".to_owned(), name: "Pixel Fold".to_owned(), booted: false, ..pixel() };
    let page = with_platforms(vec![iphone(), pixel(), fold], None, None);
    assert_eq!(page.at("devices-local-ios").expect("the iOS section").name, "iOS Simulators");
    let android = page.at("devices-local-android").expect("the Android section");
    assert_eq!(android.name, "Android Emulators");
    let top = |name: &str| page.line(name).expect(name).info.rect[1];
    assert!(top("iOS Simulators") < top("Android Emulators"), "iOS is listed first");
    assert!(page.shows("Android 15.0 · Booted"));
    assert!(page.has("Open Pixel 9"));
    assert!(page.has("Boot and open Pixel Fold"));
    // The Android section holds only Android devices.
    assert!(android.text.contains("Pixel 9") && !android.text.contains("iPhone 17 Pro"), "{}", android.text);
}

/// ts: a platform this Mac cannot run says why instead of listing nothing
#[test]
fn a_platform_this_mac_cannot_run_says_why_instead_of_listing_nothing() {
    let reason = "Android SDK not found. Install it with Android Studio, or set ANDROID_HOME to your SDK folder.";
    let page = with_platforms(vec![iphone()], None, Some(reason));
    assert!(page.line("Android Emulators").is_some());
    assert!(page.shows("Android SDK not found. Install it with Android Studio, or set ANDROID_HOME"));
    assert!(page.has("Open iPhone 17 Pro"));
    let empty = with_platforms(Vec::new(), Some("Xcode was not found."), None);
    assert!(empty.shows("Xcode was not found."));
    assert!(empty.shows("No Android emulators found. Create one in Android Studio"));
    empty.assert_no_coloured_borders();
}

/// ts: a paired Mac's Android emulators get their own section under that Mac
#[test]
fn a_paired_macs_android_emulators_get_their_own_section_under_that_mac() {
    let mut state = ready(vec![iphone(), DeviceSummary { host_id: "peer:studio".to_owned(), ..pixel() }]);
    state.hosts = vec![this_mac(DeviceHostStatus::Ready), peer("peer:studio", "Studio", DeviceHostStatus::Ready)];
    let page = view(state);
    let studio = page.at("devices-host-peer:studio").expect("Studio's group");
    assert!(page.at("devices-peer:studio-android").is_some() && studio.text.contains("Android Emulators"));
    assert!(page.at("devices-peer:studio-ios").is_none());
}

/// ts: an Android viewer swaps the iOS rail for Back, Home, Recents, and Power
#[test]
fn an_android_viewer_swaps_the_ios_rail_for_back_home_recents_and_power() {
    let page = Page::viewer(TestHost::viewing(pixel()), Some(DeviceSettings::default()));
    for name in ["Back", "Home", "Recents", "Power", "Rotate", "Shut down emulator", "Close emulator"] {
        assert!(page.has(name), "{name}");
    }
    assert!(!page.has("Lock"));
    assert!(page.role("toolbar", "Emulator controls").is_some());
    assert_eq!(page.role_descriptions(), ["emulator screen"]);
    assert!((aspect(&page) - 1080.0 / 2400.0).abs() < 0.01, "{}", aspect(&page));
    // Fold controls appear only once the emulator reports a hinge.
    assert!(!page.shows("Fold device"));
}

/// Not in the TS suite, where every key needs the stream's socket: an emulator's keys go through the
/// device service, so they work while it has no picture. A simulator's wait for the stream.
#[test]
fn an_emulators_keys_work_before_its_stream() {
    let connecting = |device| {
        let mut host = TestHost::viewing(device);
        host.ui.stream_status = ViewerStreamStatus::Connecting;
        Page::panel(host)
    };
    let mut android = connecting(pixel());
    for name in ["Back", "Home", "Recents", "Power"] {
        assert!(!android.button(name).disabled(), "{name}");
    }
    android.click("viewer-rail-back");
    let back =
        |command: &DevicesCommand| matches!(command, DevicesCommand::ViewerAction { action, .. } if action == "back");
    assert!(android.host().commands.iter().any(back));
    let ios = connecting(iphone());
    assert!(ios.button("Home").disabled() && ios.button("Lock").disabled());
}

/// Not in the TS suite: shutting down asks first, and closing only closes the session.
#[test]
fn shutting_down_asks_first() {
    let mut page = Page::panel(TestHost::viewing(iphone()));
    page.click("viewer-shutdown");
    assert_eq!(page.host().ui.shutdown_confirm, Some(("local".to_owned(), "UDID-1".to_owned())));
    assert!(page.host().commands.is_empty());
    page.click("viewer-close");
    let close = DevicesCommand::CloseSession { host_id: "local".to_owned(), device_id: "UDID-1".to_owned() };
    assert_eq!(page.host().commands, [close]);
}

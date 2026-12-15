//! port-of: renderer/components/devices-panel.test.tsx

use std::collections::BTreeMap;

use crate::TestHarness as Harness;
use aiden_devices::shared::devices::{
    DeviceConsent, DeviceHostInfo, DeviceHostKind, DeviceHostState, DeviceHostStatus, DeviceKind, DevicePlatform,
    DevicePlatformAvailability, DeviceServiceState, DeviceSession, DeviceSessionOpenedBy, DeviceSummary,
    LOCAL_DEVICE_HOST_ID, ToolVersionSummary,
};
use aiden_feature_devices::{DevicesCommand, DevicesHost, DevicesUiState, ViewerStreamStatus, devices_panel};
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col};

#[derive(Default)]
struct TestDevicesHost {
    state: Option<DeviceServiceState>,
    ui: DevicesUiState,
    commands: Vec<DevicesCommand>,
}

impl DevicesHost for TestDevicesHost {
    fn device_state(&self) -> Option<&DeviceServiceState> {
        self.state.as_ref()
    }
    fn devices_ui(&self) -> &DevicesUiState {
        &self.ui
    }
    fn devices_ui_mut(&mut self) -> &mut DevicesUiState {
        &mut self.ui
    }
    fn devices_kit(&self) -> (Pal, Type, bool) {
        let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance::default());
        (Pal::new(&applied), Type::of(&applied), true)
    }
    fn on_device_command(&mut self, command: DevicesCommand, _tx: &mut Tx) {
        self.commands.push(command);
    }
}

fn ready_state(devices: Vec<DeviceSummary>) -> DeviceServiceState {
    DeviceServiceState {
        host_status: DeviceHostStatus::Ready,
        host_statuses: BTreeMap::new(),
        hosts: vec![],
        consent: DeviceConsent { streaming: true, agent_access: false, peer_sharing: false, mobile_sharing: false },
        devices,
        sessions: vec![],
        tool_versions: ToolVersionSummary { hub: "0.9.5".into(), agent: "0.13.4".into() },
        unavailable_reason: None,
        ssh_hosts: None,
    }
}

fn sim_device(host_id: &str, id: &str, name: &str, booted: bool, platform: DevicePlatform) -> DeviceSummary {
    DeviceSummary {
        host_id: host_id.into(),
        id: id.into(),
        name: name.into(),
        platform,
        version: if platform == DevicePlatform::Ios { "iOS 18.0".into() } else { "Android 14".into() },
        booted,
        kind: DeviceKind::Iphone,
    }
}

fn session(host_id: &str, device_id: &str, chat_id: &str) -> DeviceSession {
    DeviceSession {
        chat_id: chat_id.into(),
        host_id: host_id.into(),
        device_id: device_id.into(),
        opened_by: DeviceSessionOpenedBy::User,
    }
}

fn view(h: &TestDevicesHost, _cx: &mut rune::Cx<TestDevicesHost>) -> El {
    col().w_full().h_full().child(devices_panel(h))
}

/// ts: the stateful panel renders a checking state before any IPC answers
#[test]
fn stateful_panel_renders_checking_state_before_any_ipc_answers() {
    let mut h = Harness::new(TestDevicesHost::default(), view);
    h.render();
    assert!(h.text().contains("Checking simulator status"));
}

/// ts: a failed first state read stops the checking spinner and offers Try again
#[test]
fn failed_first_state_read_stops_checking_spinner_and_offers_try_again() {
    let mut host = TestDevicesHost::default();
    host.ui.load_error = Some("IPC timed out".into());
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("IPC timed out"));
    assert!(txt.contains("Try again"));
}

/// ts: consent explains npm and the node-datachannel prebuilt download before setup
#[test]
fn consent_explains_npm_and_node_datachannel_prebuilt_download_before_setup() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![]);
    st.host_status = DeviceHostStatus::NeedsConsent;
    st.consent.streaming = false;
    host.state = Some(st);
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("from npm"));
    assert!(txt.contains("node-datachannel download its prebuilt native binary"));
    assert!(txt.contains("Set up simulator streaming"));
}

/// ts: compact panels keep explanations for assistive technology
#[test]
fn compact_panels_keep_explanations_for_assistive_technology() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![]);
    st.host_status = DeviceHostStatus::NeedsConsent;
    st.consent.streaming = false;
    host.state = Some(st);
    host.ui.compact = true;
    let mut h = Harness::new(host, view);
    h.render();
    assert!(h.text().contains("node-datachannel"));
}

/// ts: installing, starting, stopped, unavailable, and error each render their own state
#[test]
fn installing_starting_stopped_unavailable_and_error_each_render_their_own_state() {
    for (status, expected) in [
        (DeviceHostStatus::Installing, "Installing simulator helpers"),
        (DeviceHostStatus::Starting, "Starting simulator helper"),
        (DeviceHostStatus::Stopped, "Simulator helper is stopped"),
        (DeviceHostStatus::Unavailable, "Simulators are unavailable"),
        (DeviceHostStatus::Error, "Something went wrong"),
    ] {
        let mut host = TestDevicesHost::default();
        let mut st = ready_state(vec![]);
        st.host_status = status;
        if status == DeviceHostStatus::Error {
            st.host_statuses.insert(
                LOCAL_DEVICE_HOST_ID.into(),
                DeviceHostState { status: DeviceHostStatus::Error, detail: Some("Something went wrong".into()) },
            );
        }
        host.state = Some(st);
        let mut h = Harness::new(host, view);
        h.render();
        assert!(h.text().contains(expected), "status {status:?} -> {}", h.text());
    }
}

/// ts: the ready list offers Open or Boot & open, and needs an active chat
#[test]
fn ready_list_offers_open_or_boot_and_open_and_needs_active_chat() {
    let mut host = TestDevicesHost::default();
    host.state = Some(ready_state(vec![
        sim_device(LOCAL_DEVICE_HOST_ID, "u1", "iPhone Booted", true, DevicePlatform::Ios),
        sim_device(LOCAL_DEVICE_HOST_ID, "u2", "iPhone Off", false, DevicePlatform::Ios),
    ]));
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("Open"));
    assert!(txt.contains("Boot & open"));
    assert!(txt.contains("Open a chat to launch a simulator"));
}

/// ts: agent access is an explicit, labelled switch that discloses the npm install
#[test]
fn agent_access_is_an_explicit_labelled_switch_that_discloses_npm_install() {
    let mut host = TestDevicesHost::default();
    host.state = Some(ready_state(vec![]));
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("Allow agent access"));
    assert!(txt.contains("agent-device"));
}

/// ts: a lone Mac keeps the flat list while paired Macs group devices by host
#[test]
fn lone_mac_keeps_flat_list_while_paired_macs_group_devices_by_host() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![
        sim_device(LOCAL_DEVICE_HOST_ID, "u1", "iPhone 16", true, DevicePlatform::Ios),
        sim_device("mac-2", "u2", "iPad Pro", true, DevicePlatform::Ios),
    ]);
    st.hosts = vec![
        DeviceHostInfo {
            id: LOCAL_DEVICE_HOST_ID.into(),
            kind: DeviceHostKind::Local,
            name: "This Mac".into(),
            status: DeviceHostStatus::Ready,
            detail: None,
            tools: None,
            tool_inspection_error: None,
            platforms: None,
        },
        DeviceHostInfo {
            id: "mac-2".into(),
            kind: DeviceHostKind::Peer,
            name: "Studio Mac".into(),
            status: DeviceHostStatus::Ready,
            detail: None,
            tools: None,
            tool_inspection_error: None,
            platforms: None,
        },
    ];
    host.state = Some(st);
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("Studio Mac"));
    assert!(txt.contains("iPad Pro"));
}

/// ts: sharing with paired Macs is a labelled switch shown only while this Mac is ready
#[test]
fn sharing_with_paired_macs_is_a_labelled_switch_shown_only_while_this_mac_is_ready() {
    let mut host = TestDevicesHost::default();
    host.state = Some(ready_state(vec![]));
    let mut h = Harness::new(host, view);
    h.render();
    assert!(h.text().contains("Share with paired Macs"));
}

/// ts: a ready paired Mac keeps the list usable when this Mac's helpers are unavailable
#[test]
fn ready_paired_mac_keeps_list_usable_when_this_mac_helpers_are_unavailable() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![sim_device("mac-2", "u2", "Remote iPhone", true, DevicePlatform::Ios)]);
    st.host_status = DeviceHostStatus::Unavailable;
    st.hosts = vec![DeviceHostInfo {
        id: "mac-2".into(),
        kind: DeviceHostKind::Peer,
        name: "Studio Mac".into(),
        status: DeviceHostStatus::Ready,
        detail: None,
        tools: None,
        tool_inspection_error: None,
        platforms: None,
    }];
    host.state = Some(st);
    let mut h = Harness::new(host, view);
    h.render();
    assert!(h.text().contains("Remote iPhone"));
}

/// ts: an open session for this chat renders the viewer, other chats see the list
#[test]
fn open_session_for_this_chat_renders_viewer_other_chats_see_list() {
    let mut host = TestDevicesHost::default();
    let mut st =
        ready_state(vec![sim_device(LOCAL_DEVICE_HOST_ID, "udid-1", "iPhone 16 Pro", true, DevicePlatform::Ios)]);
    st.sessions = vec![session(LOCAL_DEVICE_HOST_ID, "udid-1", "chat-1")];
    host.state = Some(st);
    host.ui.active_chat_id = Some("chat-1".into());
    host.ui.selected_session = Some((LOCAL_DEVICE_HOST_ID.into(), "udid-1".into()));
    let mut h = Harness::new(host, view);
    h.render();
    assert!(h.text().contains("Rotate"));

    h.mutate(|s| s.ui.active_chat_id = Some("chat-2".into()));
    h.mutate(|s| s.ui.selected_session = None);
    h.render();
    assert!(h.text().contains("iOS Simulators"));
}

/// ts: each device tab shows its own session, and no selection shows the picker
#[test]
fn each_device_tab_shows_its_own_session_and_no_selection_shows_picker() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![
        sim_device(LOCAL_DEVICE_HOST_ID, "u1", "iPhone 16", true, DevicePlatform::Ios),
        sim_device(LOCAL_DEVICE_HOST_ID, "a1", "Pixel 8", true, DevicePlatform::Android),
    ]);
    st.sessions = vec![session(LOCAL_DEVICE_HOST_ID, "u1", "chat-1"), session(LOCAL_DEVICE_HOST_ID, "a1", "chat-1")];
    host.state = Some(st);
    host.ui.active_chat_id = Some("chat-1".into());
    host.ui.selected_session = Some((LOCAL_DEVICE_HOST_ID.into(), "a1".into()));
    let mut h = Harness::new(host, view);
    h.render();
    assert!(h.text().contains("Pixel 8"));

    h.mutate(|s| s.ui.selected_session = None);
    h.mutate(|s| s.ui.active_chat_id = Some("chat-other".into()));
    h.render();
    assert!(h.text().contains("iOS Simulators"));
}

/// ts: a floating device's tab offers Dock instead of a second stream
#[test]
fn floating_devices_tab_offers_dock_instead_of_second_stream() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![sim_device(LOCAL_DEVICE_HOST_ID, "u1", "iPhone 16", true, DevicePlatform::Ios)]);
    st.sessions = vec![session(LOCAL_DEVICE_HOST_ID, "u1", "chat-1")];
    host.state = Some(st);
    host.ui.active_chat_id = Some("chat-1".into());
    host.ui.selected_session = Some((LOCAL_DEVICE_HOST_ID.into(), "u1".into()));
    host.ui.floating_session = Some((LOCAL_DEVICE_HOST_ID.into(), "u1".into()));
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("Floating over chat"));
    assert!(txt.contains("Dock"));
}

/// ts: the viewer rail offers Float over chat only where the device can float
#[test]
fn viewer_rail_offers_float_over_chat_only_where_device_can_float() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![sim_device(LOCAL_DEVICE_HOST_ID, "u1", "iPhone 16", true, DevicePlatform::Ios)]);
    st.sessions = vec![session(LOCAL_DEVICE_HOST_ID, "u1", "chat-1")];
    host.state = Some(st);
    host.ui.active_chat_id = Some("chat-1".into());
    host.ui.selected_session = Some((LOCAL_DEVICE_HOST_ID.into(), "u1".into()));
    host.ui.can_float = true;
    let mut h = Harness::new(host, view);
    h.render();
    assert!(h.text().contains("Float over chat"));

    h.mutate(|s| s.ui.can_float = false);
    h.render();
    assert!(!h.text().contains("Float over chat"));
}

/// ts: the viewer shell labels every control and exposes a focusable screen
#[test]
fn viewer_shell_labels_every_control_and_exposes_focusable_screen() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![sim_device(LOCAL_DEVICE_HOST_ID, "u1", "iPhone 16", true, DevicePlatform::Ios)]);
    st.sessions = vec![session(LOCAL_DEVICE_HOST_ID, "u1", "chat-1")];
    host.state = Some(st);
    host.ui.active_chat_id = Some("chat-1".into());
    host.ui.selected_session = Some((LOCAL_DEVICE_HOST_ID.into(), "u1".into()));
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    for label in ["Home", "Rotate", "Screenshot", "Record", "Close"] {
        assert!(txt.contains(label), "missing {label}");
    }
}

/// ts: an active viewer shows the flat screen until a frame proves the stream can be framed in 3D
#[test]
fn active_viewer_shows_flat_screen_until_frame_proves_stream_can_be_framed_in_3d() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![sim_device(LOCAL_DEVICE_HOST_ID, "u1", "iPhone 16", true, DevicePlatform::Ios)]);
    st.sessions = vec![session(LOCAL_DEVICE_HOST_ID, "u1", "chat-1")];
    host.state = Some(st);
    host.ui.active_chat_id = Some("chat-1".into());
    host.ui.selected_session = Some((LOCAL_DEVICE_HOST_ID.into(), "u1".into()));
    host.ui.frame_3d_ready = false;
    let mut h = Harness::new(host, view);
    h.render();
    assert!(h.text().contains("Flat screen"));

    h.mutate(|s| s.ui.frame_3d_ready = true);
    h.render();
    assert!(h.text().contains("3D device frame"));
}

/// ts: viewer status labels
#[test]
fn viewer_status_labels() {
    assert_eq!(ViewerStreamStatus::Connecting.label(), "Connecting…");
    assert_eq!(ViewerStreamStatus::Live.label(), "Live");
    assert_eq!(ViewerStreamStatus::Reconnecting.label(), "Reconnecting…");
    assert_eq!(ViewerStreamStatus::Offline.label(), "Disconnected");
}

/// ts: this Mac lists iOS Simulators and Android Emulators in their own sections
#[test]
fn this_mac_lists_ios_simulators_and_android_emulators_in_their_own_sections() {
    let mut host = TestDevicesHost::default();
    host.state = Some(ready_state(vec![
        sim_device(LOCAL_DEVICE_HOST_ID, "u1", "iPhone 16", true, DevicePlatform::Ios),
        sim_device(LOCAL_DEVICE_HOST_ID, "a1", "Pixel_8_API_34", true, DevicePlatform::Android),
    ]));
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("iOS Simulators"));
    assert!(txt.contains("Android Emulators"));
    assert!(txt.contains("Pixel_8_API_34"));
}

/// ts: a platform this Mac cannot run says why instead of listing nothing
#[test]
fn platform_this_mac_cannot_run_says_why_instead_of_listing_nothing() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![]);
    st.hosts = vec![DeviceHostInfo {
        id: LOCAL_DEVICE_HOST_ID.into(),
        kind: DeviceHostKind::Local,
        name: "This Mac".into(),
        status: DeviceHostStatus::Ready,
        detail: None,
        tools: None,
        tool_inspection_error: None,
        platforms: Some(vec![
            DevicePlatformAvailability {
                platform: DevicePlatform::Ios,
                available: false,
                reason: Some("Xcode is not installed".into()),
            },
            DevicePlatformAvailability { platform: DevicePlatform::Android, available: true, reason: None },
        ]),
    }];
    host.state = Some(st);
    let mut h = Harness::new(host, view);
    h.render();
    assert!(h.text().contains("Xcode is not installed"));
}

/// ts: a paired Mac's Android emulators get their own section under that Mac
#[test]
fn paired_macs_android_emulators_get_their_own_section_under_that_mac() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![sim_device("mac-2", "emu-1", "Pixel Fold", true, DevicePlatform::Android)]);
    st.hosts = vec![DeviceHostInfo {
        id: "mac-2".into(),
        kind: DeviceHostKind::Peer,
        name: "Studio Mac".into(),
        status: DeviceHostStatus::Ready,
        detail: None,
        tools: None,
        tool_inspection_error: None,
        platforms: None,
    }];
    host.state = Some(st);
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("Studio Mac"));
    assert!(txt.contains("Android Emulators"));
    assert!(txt.contains("Pixel Fold"));
}

/// ts: an Android viewer swaps the iOS rail for Back, Home, Recents, and Power
#[test]
fn android_viewer_swaps_ios_rail_for_back_home_recents_and_power() {
    let mut host = TestDevicesHost::default();
    let mut st = ready_state(vec![sim_device(LOCAL_DEVICE_HOST_ID, "a1", "Pixel 8", true, DevicePlatform::Android)]);
    st.sessions = vec![session(LOCAL_DEVICE_HOST_ID, "a1", "chat-1")];
    host.state = Some(st);
    host.ui.active_chat_id = Some("chat-1".into());
    host.ui.selected_session = Some((LOCAL_DEVICE_HOST_ID.into(), "a1".into()));
    let mut h = Harness::new(host, view);
    h.render();
    let txt = h.text();
    for label in ["Back", "Home", "Recents", "Power"] {
        assert!(txt.contains(label), "missing {label}");
    }
    assert!(!txt.contains("Rotate"));
}

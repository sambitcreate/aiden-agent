//! port-of: renderer/components/device-mini-player.test.tsx

use std::collections::BTreeMap;

use crate::TestHarness as Harness;
use aiden_devices::shared::devices::{
    DeviceConsent, DeviceHostStatus, DeviceKind, DevicePlatform, DeviceServiceState, DeviceSession,
    DeviceSessionOpenedBy, DeviceSummary, LOCAL_DEVICE_HOST_ID, ToolVersionSummary,
};
use aiden_feature_devices::{
    DeviceMiniPlayerRect, DevicesCommand, DevicesHost, DevicesUiState, device_mini_player, simulator_settings,
};
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col};

struct MiniHarness {
    state: Option<DeviceServiceState>,
    ui: DevicesUiState,
    commands: Vec<DevicesCommand>,
}

impl DevicesHost for MiniHarness {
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

fn state_with(platform: DevicePlatform) -> DeviceServiceState {
    DeviceServiceState {
        host_status: DeviceHostStatus::Ready,
        host_statuses: BTreeMap::new(),
        hosts: vec![],
        consent: DeviceConsent { streaming: true, agent_access: false, peer_sharing: false, mobile_sharing: false },
        devices: vec![DeviceSummary {
            host_id: LOCAL_DEVICE_HOST_ID.into(),
            id: "d1".into(),
            name: if platform == DevicePlatform::Android { "Pixel 8".into() } else { "iPhone 16".into() },
            platform,
            version: "18.0".into(),
            booted: true,
            kind: DeviceKind::Iphone,
        }],
        sessions: vec![DeviceSession {
            chat_id: "chat-1".into(),
            host_id: LOCAL_DEVICE_HOST_ID.into(),
            device_id: "d1".into(),
            opened_by: DeviceSessionOpenedBy::User,
        }],
        tool_versions: ToolVersionSummary { hub: "0.9.5".into(), agent: "0.13.4".into() },
        unavailable_reason: None,
        ssh_hosts: None,
    }
}

fn mini_view(h: &MiniHarness, _cx: &mut rune::Cx<MiniHarness>) -> El {
    let mut root = col().w_full().h_full();
    let rect = DeviceMiniPlayerRect { x: 100.0, y: 60.0, width: 260.0, height: 400.0 };
    if let Some(el) = device_mini_player(h, rect) {
        root = root.child(el);
    }
    root
}

fn settings_view(h: &MiniHarness, _cx: &mut rune::Cx<MiniHarness>) -> El {
    col().w_full().h_full().child(simulator_settings(h, true))
}

/// ts: the floating player is a labelled, keyboard-reachable surface with Home, Rotate, Dock and Close
#[test]
fn floating_player_is_labelled_keyboard_reachable_surface_with_home_rotate_dock_and_close() {
    let mut ui = DevicesUiState { active_chat_id: Some("chat-1".into()), ..Default::default() };
    ui.floating_session = Some((LOCAL_DEVICE_HOST_ID.into(), "d1".into()));
    let mut h =
        Harness::new(MiniHarness { state: Some(state_with(DevicePlatform::Ios)), ui, commands: vec![] }, mini_view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("iPhone 16"));
    assert!(h.find_label("Home").is_some());
    assert!(h.find_label("Rotate").is_some());
    assert!(h.find_label("Dock device in its tab").is_some());
    assert!(h.find_label("Close floating device").is_some());
    assert!(h.click_label("Home"));
    assert!(h.click_label("Rotate"));
    assert!(h.click_label("Dock device in its tab"));
    // Close hides the player; it never ends the simulator session.
    assert!(h.click_label("Close floating device"));
    let target = |action: &str| DevicesCommand::ViewerAction {
        host_id: LOCAL_DEVICE_HOST_ID.into(),
        device_id: "d1".into(),
        action: action.into(),
    };
    assert_eq!(
        h.state().commands,
        vec![
            target("home"),
            target("rotate"),
            DevicesCommand::DockSession { host_id: LOCAL_DEVICE_HOST_ID.into(), device_id: "d1".into() },
            DevicesCommand::HideFloating { host_id: LOCAL_DEVICE_HOST_ID.into(), device_id: "d1".into() },
        ]
    );

    // Another chat's device never floats over this chat.
    h.mutate(|s| s.ui.active_chat_id = Some("chat-2".into()));
    h.render();
    assert!(h.find_label("Dock device in its tab").is_none());
}

/// ts: a floating Android emulator offers Back, Home and Recents instead of the iOS Rotate
#[test]
fn floating_android_emulator_offers_back_home_and_recents_instead_of_ios_rotate() {
    let mut ui = DevicesUiState { active_chat_id: Some("chat-1".into()), ..Default::default() };
    ui.floating_session = Some((LOCAL_DEVICE_HOST_ID.into(), "d1".into()));
    let mut h =
        Harness::new(MiniHarness { state: Some(state_with(DevicePlatform::Android)), ui, commands: vec![] }, mini_view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("Pixel 8"));
    for label in ["Back", "Home", "Recents", "Dock device in its tab", "Close floating device"] {
        assert!(h.find_label(label).is_some(), "missing {label}");
    }
    assert!(h.find_label("Rotate").is_none());
    assert!(h.click_label("Back"));
    assert!(h.click_label("Home"));
    assert!(h.click_label("Recents"));
    assert_eq!(h.state().commands.len(), 3);
}

/// ts: Settings offers the auto-show floating device switch
#[test]
fn settings_offers_auto_show_floating_device_switch() {
    let mut h = Harness::new(
        MiniHarness { state: Some(state_with(DevicePlatform::Ios)), ui: DevicesUiState::default(), commands: vec![] },
        settings_view,
    );
    h.render();
    assert!(h.text().contains("Auto-show floating device"));
    assert!(h.click_key("sim-settings-auto-float"));
    assert!(h.state().commands.contains(&DevicesCommand::SetAutoShowFloating { enabled: true }));
}

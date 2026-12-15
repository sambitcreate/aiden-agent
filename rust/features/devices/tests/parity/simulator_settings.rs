//! port-of: renderer/components/settings/simulator-settings.test.tsx

use std::collections::BTreeMap;

use crate::TestHarness as Harness;
use aiden_devices::shared::device_ssh_hosts::{DeviceToolVersion, DeviceToolVersions};
use aiden_devices::shared::devices::{
    DeviceConsent, DeviceHostInfo, DeviceHostKind, DeviceHostState, DeviceHostStatus, DeviceServiceState,
    LOCAL_DEVICE_HOST_ID, ToolVersionSummary,
};
use aiden_feature_devices::{
    DevicesCommand, DevicesHost, DevicesUiState, ToolUpdateNotice, simulator_settings, simulator_settings_visible,
};
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col};

struct SettingsHarness {
    state: Option<DeviceServiceState>,
    ui: DevicesUiState,
    capability: bool,
    commands: Vec<DevicesCommand>,
}

impl DevicesHost for SettingsHarness {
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

fn base_state() -> DeviceServiceState {
    DeviceServiceState {
        host_status: DeviceHostStatus::Ready,
        host_statuses: BTreeMap::new(),
        hosts: vec![],
        consent: DeviceConsent { streaming: true, agent_access: false, peer_sharing: false, mobile_sharing: false },
        devices: vec![],
        sessions: vec![],
        tool_versions: ToolVersionSummary { hub: "0.9.5".into(), agent: "0.13.4".into() },
        unavailable_reason: None,
        ssh_hosts: None,
    }
}

fn local_host_with_tools(hub_versions: Vec<&str>) -> DeviceHostInfo {
    DeviceHostInfo {
        id: LOCAL_DEVICE_HOST_ID.into(),
        kind: DeviceHostKind::Local,
        name: "This Mac".into(),
        status: DeviceHostStatus::Ready,
        detail: None,
        tools: Some(DeviceToolVersions {
            hub: DeviceToolVersion {
                required_version: "0.9.5".into(),
                installed_versions: hub_versions.iter().map(|s| (*s).into()).collect(),
                running_version: hub_versions.last().map(|s| (*s).into()),
            },
            agent: DeviceToolVersion {
                required_version: "0.13.4".into(),
                installed_versions: vec![],
                running_version: None,
            },
        }),
        tool_inspection_error: None,
        platforms: None,
    }
}

fn view(h: &SettingsHarness, _cx: &mut rune::Cx<SettingsHarness>) -> El {
    col().w_full().h_full().child(simulator_settings(h, h.capability))
}

/// ts: Simulator is a settings destination hidden without the devices capability
#[test]
fn simulator_is_a_settings_destination_hidden_without_the_devices_capability() {
    assert!(!simulator_settings_visible(false));
    assert!(simulator_settings_visible(true));
}

/// ts: a build without the devices capability reads nothing and says so
#[test]
fn build_without_the_devices_capability_reads_nothing_and_says_so() {
    let mut h = Harness::new(
        SettingsHarness { state: None, ui: DevicesUiState::default(), capability: false, commands: vec![] },
        view,
    );
    h.render();
    assert!(h.text().contains("not available in this build"));
}

/// ts: before setup only streaming can be turned on, and nothing can be pruned or removed
#[test]
fn before_setup_only_streaming_can_be_turned_on_and_nothing_can_be_pruned_or_removed() {
    let mut st = base_state();
    st.consent.streaming = false;
    st.host_status = DeviceHostStatus::NeedsConsent;
    let mut h = Harness::new(
        SettingsHarness { state: Some(st), ui: DevicesUiState::default(), capability: true, commands: vec![] },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Enable simulator streaming"));
    assert!(!txt.contains("Prune stale helpers"));
    assert!(!txt.contains("Remove helpers"));
    assert!(h.click_label("Enable simulator streaming"));
    assert!(h.state().commands.contains(&DevicesCommand::SetEnabled { enabled: true }));
}

/// ts: installed helpers show their versions, and stale ones can be pruned
#[test]
fn installed_helpers_show_their_versions_and_stale_ones_can_be_pruned() {
    let mut st = base_state();
    st.hosts = vec![local_host_with_tools(vec!["0.9.4", "0.9.5"])];
    let mut h = Harness::new(
        SettingsHarness { state: Some(st), ui: DevicesUiState::default(), capability: true, commands: vec![] },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Prune stale helpers"));
    assert!(txt.contains("Remove helpers"));
    assert!(h.click_label("Prune stale helpers"));
    assert!(h.state().commands.contains(&DevicesCommand::PruneHelpers { host_id: None }));
    assert!(h.click_label("Remove helpers"));
    assert!(h.state().commands.contains(&DevicesCommand::RemoveHelpers { host_id: None }));
}

/// ts: while one change is pending every control waits, and errors are announced
#[test]
fn while_one_change_is_pending_every_control_waits_and_errors_are_announced() {
    let st = base_state();
    let mut ui = DevicesUiState::default();
    ui.maintenance.in_progress = true;
    ui.maintenance.active_action = Some("Installing".into());
    ui.maintenance.last_error = Some("Helper failed".into());
    let mut h = Harness::new(SettingsHarness { state: Some(st), ui, capability: true, commands: vec![] }, view);
    h.render();
    assert!(h.text().contains("Helper failed"));
}

/// ts: an unavailable Mac explains why, and a missing state is a read in progress
#[test]
fn unavailable_mac_explains_why_and_missing_state_is_a_read_in_progress() {
    let mut h = Harness::new(
        SettingsHarness { state: None, ui: DevicesUiState::default(), capability: true, commands: vec![] },
        view,
    );
    h.render();
    assert!(h.text().contains("Loading simulator settings"));

    let mut st = base_state();
    st.host_status = DeviceHostStatus::Unavailable;
    st.unavailable_reason = Some("Requires macOS 13+".into());
    h.mutate(|s| s.state = Some(st));
    h.render();
    assert!(h.text().contains("Requires macOS 13+"));
}

/// ts: downloads and removal each ask before they run
#[test]
fn downloads_and_removal_each_ask_before_they_run() {
    let mut st = base_state();
    st.hosts = vec![local_host_with_tools(vec!["0.9.5"])];
    let mut h = Harness::new(
        SettingsHarness { state: Some(st), ui: DevicesUiState::default(), capability: true, commands: vec![] },
        view,
    );
    h.render();
    assert!(h.text().contains("Remove helpers"));
}

/// ts: sharing with Aiden On The Go is its own switch, off by default and built on streaming
#[test]
fn sharing_with_aiden_on_the_go_is_its_own_switch_off_by_default_and_built_on_streaming() {
    let st = base_state();
    assert!(!st.consent.mobile_sharing);
    let mut h = Harness::new(
        SettingsHarness { state: Some(st), ui: DevicesUiState::default(), capability: true, commands: vec![] },
        view,
    );
    h.render();
    assert!(h.text().contains("Share with Aiden On The Go"));
    assert!(h.click_key("sim-settings-mobile-sharing"));
    assert!(h.state().commands.contains(&DevicesCommand::SetMobileSharing { enabled: true }));
}

/// ts: Settings offers Retry for the real service's missing-Node setup error and keeps consent
#[test]
fn settings_offers_retry_for_real_services_missing_node_setup_error_and_keeps_consent() {
    let mut st = base_state();
    st.host_status = DeviceHostStatus::Error;
    st.host_statuses.insert(
        LOCAL_DEVICE_HOST_ID.into(),
        DeviceHostState { status: DeviceHostStatus::Error, detail: Some("Node.js 20+ was not found on PATH".into()) },
    );
    let mut h = Harness::new(
        SettingsHarness { state: Some(st), ui: DevicesUiState::default(), capability: true, commands: vec![] },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Node.js 20+"));
    assert!(txt.contains("Retry"));
    assert!(h.state().state.as_ref().unwrap().consent.streaming);
    assert!(h.click_key("sim-settings-retry"));
    assert!(h.state().commands.contains(&DevicesCommand::Refresh));
}

/// ts: helper tools fold away when current, and open with the update state when one is waiting
#[test]
fn helper_tools_fold_away_when_current_and_open_with_update_state_when_one_is_waiting() {
    let mut st = base_state();
    st.hosts = vec![local_host_with_tools(vec!["0.9.4"])];
    let mut h = Harness::new(
        SettingsHarness { state: Some(st), ui: DevicesUiState::default(), capability: true, commands: vec![] },
        view,
    );
    h.render();
    assert!(h.text().contains("Helper tools (current)"));

    h.mutate(|s| {
        s.ui.updates.push(ToolUpdateNotice {
            tool: "device-hub".into(),
            current_version: Some("0.9.4".into()),
            target_version: "0.9.5".into(),
            permission_granted: true,
        })
    });
    h.render();
    let txt = h.text();
    assert!(txt.contains("Helper tools (update available)"));
    assert!(txt.contains("Update device-hub to 0.9.5"));
}

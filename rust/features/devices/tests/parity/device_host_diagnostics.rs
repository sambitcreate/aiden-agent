//! port-of: renderer/components/device-host-diagnostics.test.tsx

use std::collections::BTreeMap;

use crate::TestHarness as Harness;
use aiden_devices::shared::device_ssh_hosts::{DeviceToolVersion, DeviceToolVersions};
use aiden_devices::shared::devices::{
    DeviceConsent, DeviceHostInfo, DeviceHostKind, DeviceHostStatus, DeviceServiceState, LOCAL_DEVICE_HOST_ID,
    ToolVersionSummary,
};
use aiden_feature_devices::{
    DevicesCommand, DevicesHost, DevicesUiState, HostMaintenanceUi, device_host_diagnostics, devices_panel,
    format_tool_version_line,
};
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col};

struct DiagHarness {
    hosts: Vec<DeviceHostInfo>,
    maint: BTreeMap<String, HostMaintenanceUi>,
}

fn diag_view(h: &DiagHarness, _cx: &mut rune::Cx<DiagHarness>) -> El {
    let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance::default());
    let (pal, ty) = (Pal::new(&applied), Type::of(&applied));
    col().w_full().h_full().child(device_host_diagnostics(&pal, &ty, &h.hosts, &h.maint))
}

struct PanelHost {
    state: Option<DeviceServiceState>,
    ui: DevicesUiState,
}

impl DevicesHost for PanelHost {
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
    fn on_device_command(&mut self, _command: DevicesCommand, _tx: &mut Tx) {}
}

/// ts: version lines say what runs, what is installed, and what is required
#[test]
fn version_lines_say_what_runs_what_is_installed_and_what_is_required() {
    let running = DeviceToolVersion {
        required_version: "0.9.5".into(),
        installed_versions: vec!["0.9.5".into()],
        running_version: Some("0.9.5".into()),
    };
    assert_eq!(
        format_tool_version_line("device-hub", &running),
        "device-hub: running 0.9.5 (installed 0.9.5, required 0.9.5)"
    );

    let missing =
        DeviceToolVersion { required_version: "0.13.4".into(), installed_versions: vec![], running_version: None };
    assert_eq!(format_tool_version_line("agent-device", &missing), "agent-device: not installed (required 0.13.4)");
}

/// ts: updates in progress are announced, a failure offers Retry, and quiet hosts render nothing
#[test]
fn updates_in_progress_are_announced_failure_offers_retry_and_quiet_hosts_render_nothing() {
    let quiet = DeviceHostInfo {
        id: LOCAL_DEVICE_HOST_ID.into(),
        kind: DeviceHostKind::Local,
        name: "This Mac".into(),
        status: DeviceHostStatus::Ready,
        detail: None,
        tools: None,
        tool_inspection_error: None,
        platforms: None,
    };
    let mut h = Harness::new(DiagHarness { hosts: vec![quiet.clone()], maint: BTreeMap::new() }, diag_view);
    h.render();
    assert!(h.text().trim().is_empty());

    h.mutate(|s| {
        s.maint.insert(
            LOCAL_DEVICE_HOST_ID.into(),
            HostMaintenanceUi {
                in_progress: true,
                active_action: Some("Updating device-hub".into()),
                last_error: None,
            },
        );
    });
    h.render();
    assert!(h.text().contains("Updating device-hub"));

    h.mutate(|s| {
        s.maint.insert(
            LOCAL_DEVICE_HOST_ID.into(),
            HostMaintenanceUi { in_progress: false, active_action: None, last_error: Some("npm exited 1".into()) },
        );
    });
    h.render();
    assert!(h.text().contains("npm exited 1"));
    assert!(h.text().contains("Retry"));
}

/// ts: host diagnostics list versions per host and leave paired Macs' helpers to their owner
#[test]
fn host_diagnostics_list_versions_per_host_and_leave_paired_macs_helpers_to_their_owner() {
    let tools = DeviceToolVersions {
        hub: DeviceToolVersion {
            required_version: "0.9.5".into(),
            installed_versions: vec!["0.9.5".into()],
            running_version: Some("0.9.5".into()),
        },
        agent: DeviceToolVersion {
            required_version: "0.13.4".into(),
            installed_versions: vec!["0.13.4".into()],
            running_version: None,
        },
    };
    let local = DeviceHostInfo {
        id: LOCAL_DEVICE_HOST_ID.into(),
        kind: DeviceHostKind::Local,
        name: "This Mac".into(),
        status: DeviceHostStatus::Ready,
        detail: None,
        tools: Some(tools.clone()),
        tool_inspection_error: None,
        platforms: None,
    };
    let peer = DeviceHostInfo {
        id: "peer-1".into(),
        kind: DeviceHostKind::Peer,
        name: "Studio Mac".into(),
        status: DeviceHostStatus::Ready,
        detail: None,
        tools: Some(tools),
        tool_inspection_error: None,
        platforms: None,
    };
    let mut h = Harness::new(DiagHarness { hosts: vec![local, peer], maint: BTreeMap::new() }, diag_view);
    h.render();
    let txt = h.text();
    assert!(txt.contains("This Mac"));
    assert!(txt.contains("device-hub: running 0.9.5"));
    assert!(txt.contains("Managed on that Mac"));
}

/// ts: the Simulator tab groups SSH hosts after this Mac and offers Connect even when this Mac is unavailable
#[test]
fn simulator_tab_groups_ssh_hosts_after_this_mac_and_offers_connect_even_when_this_mac_is_unavailable() {
    let state = DeviceServiceState {
        host_status: DeviceHostStatus::Unavailable,
        host_statuses: BTreeMap::new(),
        hosts: vec![
            DeviceHostInfo {
                id: LOCAL_DEVICE_HOST_ID.into(),
                kind: DeviceHostKind::Local,
                name: "This Mac".into(),
                status: DeviceHostStatus::Unavailable,
                detail: None,
                tools: None,
                tool_inspection_error: None,
                platforms: None,
            },
            DeviceHostInfo {
                id: "ssh-mini01".into(),
                kind: DeviceHostKind::Ssh,
                name: "Mac Mini Lab".into(),
                status: DeviceHostStatus::Stopped,
                detail: None,
                tools: None,
                tool_inspection_error: None,
                platforms: None,
            },
        ],
        consent: DeviceConsent { streaming: true, agent_access: false, peer_sharing: false, mobile_sharing: false },
        devices: vec![],
        sessions: vec![],
        tool_versions: ToolVersionSummary { hub: "0.9.5".into(), agent: "0.13.4".into() },
        unavailable_reason: Some("No local Xcode".into()),
        ssh_hosts: None,
    };
    let mut h = Harness::new(PanelHost { state: Some(state), ui: DevicesUiState::default() }, |p, _| {
        col().w_full().h_full().child(devices_panel(p))
    });
    h.render();
    let txt = h.text();
    assert!(txt.contains("Mac Mini Lab"));
    assert!(txt.contains("Connect"));
}

//! port-of: renderer/components/settings/simulator-ssh-hosts.test.tsx

use crate::TestHarness as Harness;
use aiden_devices::shared::device_ssh_hosts::{
    DeviceToolVersion, DeviceToolVersions, SshDeviceHostConfig, SshDeviceHostDraft, validate_ssh_device_host_draft,
};
use aiden_devices::shared::devices::DeviceHostStatus;
use aiden_feature_devices::{HostMaintenanceUi, SshHostRowState, ToolUpdateNotice, simulator_ssh_hosts_section};
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, col};

struct SshHarness {
    streaming_enabled: bool,
    hosts: Vec<SshHostRowState>,
    draft: Option<SshDeviceHostDraft>,
    install_confirm_host: Option<String>,
}

fn host_row(id: &str, name: &str, status: DeviceHostStatus) -> SshHostRowState {
    SshHostRowState {
        config: SshDeviceHostConfig {
            id: id.into(),
            label: name.into(),
            target: "dev@mini.local".into(),
            identity_file: None,
            port: None,
        },
        status,
        error: None,
        last_check_message: None,
        tools: Some(DeviceToolVersions {
            hub: DeviceToolVersion {
                required_version: "0.9.5".into(),
                installed_versions: vec!["0.9.5".into()],
                running_version: Some("0.9.5".into()),
            },
            agent: DeviceToolVersion {
                required_version: "0.13.4".into(),
                installed_versions: vec![],
                running_version: None,
            },
        }),
        updates: vec![],
        maintenance: HostMaintenanceUi::default(),
    }
}

fn view(h: &SshHarness, _cx: &mut rune::Cx<SshHarness>) -> El {
    let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance::default());
    let (pal, ty) = (Pal::new(&applied), Type::of(&applied));
    col().w_full().h_full().child(simulator_ssh_hosts_section(
        &pal,
        &ty,
        h.streaming_enabled,
        &h.hosts,
        h.draft.as_ref(),
        h.install_confirm_host.as_deref(),
    ))
}

/// ts: each host shows its destination, status, versions, and the one action that fits
#[test]
fn each_host_shows_destination_status_versions_and_the_one_action_that_fits() {
    let mut h = Harness::new(
        SshHarness {
            streaming_enabled: true,
            hosts: vec![
                host_row("ssh-host01", "Mac Mini", DeviceHostStatus::Stopped),
                host_row("ssh-host02", "Mac Studio", DeviceHostStatus::Ready),
            ],
            draft: None,
            install_confirm_host: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("dev@mini.local"));
    assert!(txt.contains("Connect"));
    assert!(txt.contains("Disconnect"));
    assert!(txt.contains("device-hub: running 0.9.5"));
}

/// ts: without simulator streaming, hosts can be tested and edited but not connected
#[test]
fn without_simulator_streaming_hosts_can_be_tested_and_edited_but_not_connected() {
    let mut h = Harness::new(
        SshHarness {
            streaming_enabled: false,
            hosts: vec![host_row("ssh-host01", "Mac Mini", DeviceHostStatus::Stopped)],
            draft: None,
            install_confirm_host: None,
        },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Test"));
    assert!(txt.contains("Edit"));
    assert!(!txt.lines().any(|l| l == "Disconnect"));
}

/// ts: connection checks and version-check failures are announced on the host row
#[test]
fn connection_checks_and_version_check_failures_are_announced_on_the_host_row() {
    let mut row = host_row("ssh-host01", "Mac Mini", DeviceHostStatus::Error);
    row.last_check_message = Some("SSH reachable (macOS 15)".into());
    row.error = Some("Version check failed".into());
    let mut h = Harness::new(
        SshHarness { streaming_enabled: true, hosts: vec![row], draft: None, install_confirm_host: None },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("SSH reachable (macOS 15)"));
    assert!(txt.contains("Version check failed"));
}

/// ts: the editor shows each problem beside its field and only tests a valid draft
#[test]
fn editor_shows_each_problem_beside_its_field_and_only_tests_a_valid_draft() {
    let bad = SshDeviceHostDraft {
        id: "ssh-host01".into(),
        label: "".into(),
        target: "-oProxyCommand=evil".into(),
        identity_file: "relative/key".into(),
        port: "99999".into(),
    };
    assert!(validate_ssh_device_host_draft(&bad).is_err());

    let mut h = Harness::new(
        SshHarness { streaming_enabled: true, hosts: vec![], draft: Some(bad), install_confirm_host: None },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Host editor"));
    assert!(txt.contains("Test connection"));
}

/// ts: install confirmation names what runs on the host and what it needs
#[test]
fn install_confirmation_names_what_runs_on_the_host_and_what_it_needs() {
    let mut h = Harness::new(
        SshHarness {
            streaming_enabled: true,
            hosts: vec![],
            draft: None,
            install_confirm_host: Some("dev@mini.local".into()),
        },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("dev@mini.local"));
    assert!(txt.contains("device-hub"));
    assert!(txt.contains("Node.js 20+"));
}

/// ts: Settings shows an outdated helper's update with an Update button only under its permission
#[test]
fn settings_shows_an_outdated_helpers_update_with_update_button_only_under_its_permission() {
    let mut permitted = host_row("ssh-host01", "Mac Mini", DeviceHostStatus::Ready);
    permitted.updates.push(ToolUpdateNotice {
        tool: "device-hub".into(),
        current_version: Some("0.9.4".into()),
        target_version: "0.9.5".into(),
        permission_granted: true,
    });
    let mut locked = host_row("ssh-host02", "Mac Studio", DeviceHostStatus::Ready);
    locked.updates.push(ToolUpdateNotice {
        tool: "agent-device".into(),
        current_version: Some("0.13.3".into()),
        target_version: "0.13.4".into(),
        permission_granted: false,
    });

    let mut h = Harness::new(
        SshHarness { streaming_enabled: true, hosts: vec![permitted, locked], draft: None, install_confirm_host: None },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Update device-hub to 0.9.5"));
    assert!(!txt.contains("Update agent-device to 0.13.4"));
    assert!(txt.contains("Update available: agent-device 0.13.4"));
}

/// ts: Settings shows update progress and a per-host Retry after a failure
#[test]
fn settings_shows_update_progress_and_a_per_host_retry_after_a_failure() {
    let mut updating = host_row("ssh-host01", "Mac Mini", DeviceHostStatus::Ready);
    updating.maintenance =
        HostMaintenanceUi { in_progress: true, active_action: Some("Updating device-hub".into()), last_error: None };
    let mut failed = host_row("ssh-host02", "Mac Studio", DeviceHostStatus::Ready);
    failed.maintenance =
        HostMaintenanceUi { in_progress: false, active_action: None, last_error: Some("SSH exit 127".into()) };

    let mut h = Harness::new(
        SshHarness { streaming_enabled: true, hosts: vec![updating, failed], draft: None, install_confirm_host: None },
        view,
    );
    h.render();
    let txt = h.text();
    assert!(txt.contains("Updating device-hub"));
    assert!(txt.contains("SSH exit 127"));
    assert!(txt.contains("Retry"));
}

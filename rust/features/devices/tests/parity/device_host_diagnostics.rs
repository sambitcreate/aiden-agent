//! port-of: renderer/components/device-host-diagnostics.test.tsx

use aiden_devices::shared::devices::{DeviceHostInfo, DeviceHostKind, DeviceHostStatus};
use aiden_feature_devices::{device_host_diagnostics_view, device_host_updates, tool_version_summary};
use pretty_assertions::assert_eq;
use rune::{Cx, El, col};

use crate::{Page, TestHost, host_info, service_state, this_mac, tool, tools};

fn hosts_host(hosts: Vec<DeviceHostInfo>) -> TestHost {
    let mut state = service_state(DeviceHostStatus::Ready);
    state.hosts = hosts;
    TestHost::with_state(state)
}

fn updates(host: &TestHost, _cx: &mut Cx<TestHost>) -> El {
    col().w_full().children(device_host_updates(host, &host.state.as_ref().unwrap().hosts))
}

fn diagnostics(host: &TestHost, _cx: &mut Cx<TestHost>) -> El {
    col().w_full().children(device_host_diagnostics_view(host, &host.state.as_ref().unwrap().hosts))
}

/// ts: version lines say what runs, what is installed, and what is required
#[test]
fn version_lines_say_what_runs_what_is_installed_and_what_is_required() {
    let line = |installed: &[&str], running| tool_version_summary(Some(&tool("0.12.0", installed, running)));
    assert_eq!(tool_version_summary(None), "Not checked yet");
    assert_eq!(line(&["0.12.0"], Some("0.12.0")), "0.12.0, running");
    assert_eq!(line(&["0.12.0"], None), "0.12.0, installed");
    assert_eq!(line(&["0.11.0"], None), "0.11.0 installed, 0.12.0 required");
    assert_eq!(line(&["0.11.0", "0.12.0"], Some("0.11.0")), "0.11.0 running, 0.12.0 required");
    assert_eq!(line(&[], None), "Not installed");
}

/// ts: updates in progress are announced, a failure offers Retry, and quiet hosts render nothing
#[test]
fn updates_in_progress_are_announced_a_failure_offers_retry_and_quiet_hosts_render_nothing() {
    let studio = host_info("ssh-studio", DeviceHostKind::Ssh, "Studio", DeviceHostStatus::Ready);
    let hosts = vec![
        DeviceHostInfo {
            detail: Some("Updating the device hub from 0.11.0 to 0.12.0…".to_owned()),
            ..this_mac(DeviceHostStatus::Installing)
        },
        DeviceHostInfo {
            detail: Some("Could not connect to Mac mini over SSH.".to_owned()),
            ..host_info("ssh-mini01", DeviceHostKind::Ssh, "Mac mini", DeviceHostStatus::Error)
        },
        studio.clone(),
    ];
    let mut page = Page::new(hosts_host(hosts), updates);
    let status = page.roles("status");
    assert!(status.iter().any(|n| n.text.contains("This Mac") && n.text.contains("Updating the device hub")));
    let alert = page.roles("alert");
    assert!(alert.iter().any(|n| n.text.contains("Mac mini") && n.text.contains("Could not connect")));
    assert!(!page.button("Retry Mac mini").disabled());
    assert!(!page.shows("Studio"));
    assert!(!page.has("Retry This Mac"), "progress has no Retry");
    page.click("host-update-retry-ssh-mini01");
    assert_eq!(page.host().commands.len(), 1, "Retry starts that host again");

    page.update(|host| host.ui.maintenance.in_progress = true);
    assert!(page.button("Retry Mac mini").disabled());
    let quiet = hosts_host(vec![studio.clone()]);
    assert!(device_host_updates(&quiet, &[studio]).is_none());
}

/// ts: host diagnostics list versions per host and leave paired Macs' helpers to their owner
#[test]
fn host_diagnostics_list_versions_per_host_and_leave_paired_macs_helpers_to_their_owner() {
    let hosts = vec![
        DeviceHostInfo {
            detail: Some("Xcode was not found.".to_owned()),
            tools: Some(tools(tool("0.12.0", &["0.12.0"], None), tool("0.21.12", &[], None))),
            ..this_mac(DeviceHostStatus::Unavailable)
        },
        host_info("peer-1", DeviceHostKind::Peer, "Studio Mac", DeviceHostStatus::Ready),
        DeviceHostInfo {
            tool_inspection_error: Some("Could not check versions.".to_owned()),
            ..host_info("ssh-mini01", DeviceHostKind::Ssh, "Mac mini", DeviceHostStatus::Stopped)
        },
    ];
    let page = Page::new(hosts_host(hosts), diagnostics);
    assert!(page.shows("Host diagnostics"));
    assert!(page.shows("Xcode was not found."));
    let lines: Vec<String> = page.h.elements().into_iter().filter_map(|e| e.text).collect();
    let hub = lines.iter().position(|line| line == "Device hub").expect("the hub's line");
    assert_eq!(lines[hub + 1], "0.12.0, installed");
    let hubs = lines.iter().filter(|line| *line == "Device hub").count();
    assert_eq!(hubs, 2, "This Mac and the SSH host, not the paired Mac");
    assert!(page.shows("Could not check versions."));
}

/// ts: the Simulator tab groups SSH hosts after this Mac and offers Connect even when this Mac is unavailable
#[test]
fn the_simulator_tab_groups_ssh_hosts_after_this_mac_and_offers_connect_even_when_this_mac_is_unavailable() {
    let mut state = service_state(DeviceHostStatus::Unavailable);
    state.hosts = vec![
        DeviceHostInfo { detail: Some("Xcode was not found.".to_owned()), ..this_mac(DeviceHostStatus::Unavailable) },
        DeviceHostInfo {
            detail: Some("Not connected. Aiden connects only when you ask.".to_owned()),
            ..host_info("ssh-mini01", DeviceHostKind::Ssh, "Mac mini", DeviceHostStatus::Stopped)
        },
    ];
    let page = Page::panel(TestHost::with_state(state));
    let top = |name: &str| page.line(name).expect(name).info.rect[1];
    assert!(top("Mac mini") > top("This Mac"), "This Mac comes first");
    assert!(page.has("Connect Mac mini"));
    assert!(page.has("Try again This Mac"));
    assert!(page.shows("Not connected. Aiden connects only when you ask."));
}

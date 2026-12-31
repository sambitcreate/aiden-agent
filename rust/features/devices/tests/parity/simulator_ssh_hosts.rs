//! port-of: renderer/components/settings/simulator-ssh-hosts.test.tsx

use aiden_devices::shared::device_ssh_hosts::{DeviceHostCheck, DeviceHostPlatformCheck, SshDeviceHostConfig};
use aiden_devices::shared::devices::{DeviceHostInfo, DeviceHostKind, DeviceHostStatus, DeviceServiceState};
use aiden_feature_devices::{
    DevicesCommand, HostMaintenanceUi, SshHostRowState, simulator_dialogs, simulator_settings,
    simulator_ssh_hosts_section_with_host, ssh_host_editor_form, ssh_install_description,
};
use pretty_assertions::assert_eq;
use rune::{Cx, El, TextEdit, col, el};

use crate::{Page, TestHost, host_info, service_state, this_mac, tool, tools};

fn mini() -> SshDeviceHostConfig {
    SshDeviceHostConfig {
        id: "ssh-mini01".to_owned(),
        label: "Mac mini".to_owned(),
        target: "me@mini.local".to_owned(),
        identity_file: None,
        port: Some(2222),
    }
}

fn mini_info(status: DeviceHostStatus, detail: Option<&str>) -> DeviceHostInfo {
    let info = host_info("ssh-mini01", DeviceHostKind::Ssh, "Mac mini", status);
    DeviceHostInfo { detail: detail.map(str::to_owned), ..info }
}

fn state(ssh_host: DeviceHostInfo) -> DeviceServiceState {
    let mut state = service_state(DeviceHostStatus::Ready);
    state.hosts = vec![this_mac(DeviceHostStatus::Ready), ssh_host];
    state.ssh_hosts = Some(vec![mini()]);
    state
}

fn idle() -> DeviceServiceState {
    state(mini_info(DeviceHostStatus::Stopped, None))
}

/// The section as Settings mounts it.
fn section(host: &TestHost, _cx: &mut Cx<TestHost>) -> El {
    use aiden_feature_devices::DevicesHost;
    let (p, t, _) = host.devices_kit();
    let state = host.state.as_ref().expect("a state");
    let rows: Vec<SshHostRowState> = state
        .ssh_hosts
        .iter()
        .flatten()
        .map(|config| {
            let info = state.hosts.iter().find(|info| info.id == config.id);
            SshHostRowState {
                config: config.clone(),
                status: info.map_or(DeviceHostStatus::Stopped, |info| info.status),
                error: None,
                last_check_message: None,
                tools: info.and_then(|info| info.tools.clone()),
                updates: Vec::new(),
                maintenance: HostMaintenanceUi::default(),
            }
        })
        .collect();
    let installing = host.ui.ssh_editor.install_confirm.as_deref();
    let mut root = col().key("settings-window").w_full().h_full().child(simulator_ssh_hosts_section_with_host(
        host,
        &p,
        &t,
        state.consent.streaming,
        &rows,
        None,
        installing,
    ));
    for dialog in simulator_dialogs(host) {
        root = root.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).paint_order(75).child(dialog));
    }
    root
}

fn view(state: DeviceServiceState) -> Page {
    Page::new(TestHost::with_state(state), section)
}

/// ts: each host shows its destination, status, versions, and the one action that fits
#[test]
fn each_host_shows_its_destination_status_versions_and_the_one_action_that_fits() {
    let mut page = view(idle());
    assert!(page.shows("SSH hosts"));
    assert!(page.shows("me@mini.local, port 2222"));
    assert!(page.shows("Not connected"));
    assert!(page.line("Connect").is_some(), "a disconnected host offers Connect");
    assert!(page.has("More for Mac mini"));
    page.click("ssh-act-ssh-mini01");
    assert_eq!(page.host().commands, [DevicesCommand::ConnectSshHost { host_id: "ssh-mini01".to_owned() }]);

    let install = "Install the simulator helpers on Mac mini.";
    let mut needs_install = view(state(mini_info(DeviceHostStatus::NeedsConsent, Some(install))));
    assert!(needs_install.shows("Needs install"));
    assert!(needs_install.line("Install…").is_some());
    assert!(needs_install.has("Install on Mac mini"));
    needs_install.click("ssh-act-ssh-mini01");
    assert!(needs_install.host().commands.is_empty(), "installing asks first");
    assert!(needs_install.shows("Install simulator helpers on Mac mini?"));

    let failed = view(state(mini_info(DeviceHostStatus::Error, Some("SSH to Mac mini was refused."))));
    assert!(failed.shows("SSH to Mac mini was refused."));
    assert!(failed.line("Retry").is_some());

    let mut ready = state(DeviceHostInfo {
        tools: Some(tools(tool("0.12.0", &["0.12.0"], Some("0.12.0")), tool("0.21.12", &[], None))),
        ..mini_info(DeviceHostStatus::Ready, None)
    });
    ready.consent.agent_access = true;
    let ready = view(ready);
    assert!(ready.shows("Device hub: 0.12.0, running"));
    assert!(ready.shows("Agent tools: Not installed"));
    let label = "Install agent tools…";
    assert!(ready.has("Install agent tools on Mac mini"));
    assert!(ready.line(label).is_some(), "agent access on and agent tools missing offers their install");
}

/// ts: without simulator streaming, hosts can be tested and edited but not connected
#[test]
fn without_simulator_streaming_hosts_can_be_tested_and_edited_but_not_connected() {
    let mut state = idle();
    state.consent.streaming = false;
    let page = view(state);
    assert!(page.button("Connect Mac mini").disabled());
    assert!(page.shows("Turn on simulator streaming to connect."));
    assert!(!page.button("Add SSH host").disabled(), "hosts can still be added");
    let mut page = page;
    page.click("ssh-more-ssh-mini01");
    assert!(page.role("menuitem", "Test connection").is_some());
    assert!(page.role("menuitem", "Edit…").is_some());
}

fn checked(state: DeviceServiceState, check: DeviceHostCheck) -> Page {
    let mut host = TestHost::with_state(state);
    host.ui.ssh_editor.checks.insert("ssh-mini01".to_owned(), check);
    Page::new(host, section)
}

/// ts: connection checks and version-check failures are announced on the host row
#[test]
fn connection_checks_and_version_check_failures_are_announced_on_the_host_row() {
    let inspection = "Could not check versions: Connection refused. Installed tools were not changed.";
    let refused = DeviceHostInfo {
        tool_inspection_error: Some(inspection.to_owned()),
        ..mini_info(DeviceHostStatus::Stopped, None)
    };
    let error = "Node.js 22 or newer is required on the host; found 20.1.0.".to_owned();
    let page = checked(state(refused), DeviceHostCheck::Failed { error });
    assert!(page.alerts("Node.js 22 or newer is required"));
    assert!(page.shows("Installed tools were not changed"));
    let ios = DeviceHostPlatformCheck { platform: "ios".to_owned(), available: true, reason: None };
    let passed = DeviceHostCheck::Connected { node_version: "22.12.0".to_owned(), platforms: vec![ios], tools: None };
    let connected = checked(idle(), passed);
    assert!(connected.status("Connected. Node 22.12.0. iOS Simulators available."));
}

fn editor(target: &str, identity_file: &str, change: impl FnOnce(&mut TestHost)) -> Page {
    let mut host = TestHost::with_state(idle());
    host.ui.ssh_editor.open = true;
    host.ui.ssh_editor.target = TextEdit::new(target.to_owned());
    host.ui.ssh_editor.identity_file = TextEdit::new(identity_file.to_owned());
    change(&mut host);
    Page::new(host, |host, _cx| col().w(480.0).child(ssh_host_editor_form(host)))
}

/// ts: the editor shows each problem beside its field and only tests a valid draft
#[test]
fn the_editor_shows_each_problem_beside_its_field_and_only_tests_a_valid_draft() {
    let page = editor("-oProxyCommand=x", "id_rsa", |_| {});
    let problem = |page: &Page, field: &str| page.at(&format!("{field}-error")).map(|node| node.text);
    let target = problem(&page, "ssh-editor-target").expect("the target's problem");
    assert!(target.contains("not starting with a dash"));
    assert!(problem(&page, "ssh-editor-identity").expect("the key's problem").contains("absolute path"));
    let read = |field: &str| page.at(field).expect("the field").description;
    assert_eq!(read("ssh-editor-target"), target, "a problem is read with its field");
    assert_eq!(read("ssh-editor-name"), "Shown in the Simulator tab.", "and a hint with its own");
    assert!(page.button("Test connection").disabled());
    assert!(!page.shows("Enter an SSH alias"), "untouched empty fields stay quiet until a save attempt");

    let attempted = editor("", "", |host| host.ui.ssh_editor.save_attempted = true);
    assert!(attempted.shows("Enter an SSH alias or user@host."));

    let mut valid = editor("me@mini.local", "~/.ssh/id_ed25519", |host| {
        let editor = &mut host.ui.ssh_editor;
        editor.checks.insert(String::new(), DeviceHostCheck::Local);
        editor.error = Some("Another SSH host already uses this destination.".to_owned());
    });
    assert!(!valid.button("Test connection").disabled());
    assert!(valid.shows("is this Mac"));
    assert!(valid.alerts("Another SSH host already uses this destination."));
    valid.click("ssh-editor-test");
    let sent = matches!(
        valid.host().commands.as_slice(),
        [DevicesCommand::TestSshHost { draft }] if draft.target == "me@mini.local"
    );
    assert!(sent, "{:?}", valid.host().commands);
}

/// ts: install confirmation names what runs on the host and what it needs
#[test]
fn install_confirmation_names_what_runs_on_the_host_and_what_it_needs() {
    let hub_and_agent = ssh_install_description(&mini(), "hub", true);
    let (tools, needs) = ("expo-device-hub and agent-device ", "Node.js 22 or newer and npm");
    assert!(hub_and_agent.find(tools).is_some_and(|at| hub_and_agent[at..].contains(needs)), "{hub_and_agent}");
    let hub = ssh_install_description(&mini(), "hub", false);
    assert!(hub.contains("pinned expo-device-hub into ~/.aiden/devices"));
    assert!(ssh_install_description(&mini(), "agent", true).contains("pinned agent-device into"));
    assert!(hub.contains("never in the background"));
}

fn settings(state: DeviceServiceState) -> Page {
    let mut host = TestHost::with_state(state);
    host.ui.helper_tools_open = Some(true);
    Page::new(host, |host, _cx| simulator_settings(host, true))
}

/// ts: Settings shows an outdated helper's update with an Update button only under its permission
#[test]
fn settings_shows_an_outdated_helpers_update_with_an_update_button_only_under_its_permission() {
    let mut state = idle();
    state.host_status = DeviceHostStatus::Stopped;
    state.hosts = vec![DeviceHostInfo {
        tools: Some(tools(tool("0.12.0", &["0.11.0"], None), tool("0.21.12", &["0.21.12"], Some("0.21.12")))),
        ..this_mac(DeviceHostStatus::Stopped)
    }];
    let mut page = settings(state.clone());
    assert!(page.shows("Update available"));
    assert!(page.shows("0.12.0 replaces 0.11.0 the next time the helpers start, or update now."));
    assert!(page.has("Update expo-device-hub to 0.12.0"));
    assert!(page.shows("Running 0.21.12."));
    assert!(page.has("Check versions"), "the read-only version check is offered");
    page.click("sim-update-hub");
    page.click("sim-check-versions");
    let update = DevicesCommand::UpdateTool { host_id: None, tool: "hub".to_owned() };
    assert_eq!(page.host().commands, [update, DevicesCommand::InspectTools]);

    state.consent.streaming = false;
    assert!(!settings(state).shows("Update expo-device-hub"));
}

/// ts: Settings shows update progress and a per-host Retry after a failure
#[test]
fn settings_shows_update_progress_and_a_per_host_retry_after_a_failure() {
    let refused = "Could not connect to Mac mini over SSH.";
    let mut state = state(mini_info(DeviceHostStatus::Error, Some(refused)));
    state.hosts[0] = DeviceHostInfo {
        detail: Some("Updating the device hub from 0.11.0 to 0.12.0…".to_owned()),
        ..this_mac(DeviceHostStatus::Installing)
    };
    let page = settings(state);
    assert!(page.status("Updating the device hub from 0.11.0 to 0.12.0…"));
    assert!(page.alerts(refused));
    assert!(page.has("Retry Mac mini"));
}

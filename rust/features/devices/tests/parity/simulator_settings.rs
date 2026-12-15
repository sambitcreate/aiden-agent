//! port-of: renderer/components/settings/simulator-settings.test.tsx

use aiden_devices::shared::device_ssh_hosts::DeviceToolVersion;
use aiden_devices::shared::devices::{DeviceConsent, DeviceHostInfo, DeviceHostStatus, DeviceServiceState};
use aiden_feature_devices::{DevicesCommand, SettingsConfirm, simulator_dialogs, simulator_settings};
use pretty_assertions::assert_eq;
use rune::{Cx, El, col, el};

use crate::{Page, TestHost, service_state, this_mac, tool, tools};

fn consent(streaming: bool, agent_access: bool, peer_sharing: bool, mobile_sharing: bool) -> DeviceConsent {
    DeviceConsent { streaming, agent_access, peer_sharing, mobile_sharing }
}

fn with_tools(mut state: DeviceServiceState, hub: DeviceToolVersion, agent: DeviceToolVersion) -> DeviceServiceState {
    let status = state.host_status;
    state.hosts = vec![DeviceHostInfo { tools: Some(tools(hub, agent)), ..this_mac(status) }];
    state
}

/// The toolchain fixture without any helper installed.
fn before_setup() -> DeviceServiceState {
    with_tools(service_state(DeviceHostStatus::NeedsConsent), tool("0.12.0", &[], None), tool("0.21.12", &[], None))
}

fn streaming(status: DeviceHostStatus) -> DeviceServiceState {
    let state = DeviceServiceState { consent: consent(true, false, false, false), ..service_state(status) };
    with_tools(state, tool("0.12.0", &[], None), tool("0.21.12", &[], None))
}

/// The Settings page with its window-level dialogs mounted above it, as the app does.
fn window(host: &TestHost, _cx: &mut Cx<TestHost>) -> El {
    let mut root = col().key("settings-window").w_full().h_full().child(simulator_settings(host, true));
    for dialog in simulator_dialogs(host) {
        root = root.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).paint_order(75).child(dialog));
    }
    root
}

fn settings(host: TestHost) -> Page {
    Page::new(host, window)
}

/// The page with the Helper tools section opened.
fn view(state: DeviceServiceState) -> Page {
    let mut host = TestHost::with_state(state);
    host.ui.helper_tools_open = Some(true);
    settings(host)
}

/// ts: a build without the devices capability reads nothing and says so
#[test]
fn a_build_without_the_devices_capability_reads_nothing_and_says_so() {
    let page = Page::new(TestHost::with_state(before_setup()), |host, _cx| simulator_settings(host, false));
    assert!(page.shows("not available in this build"));
    assert!(page.roles("switch").is_empty());
}

/// ts: before setup only streaming can be turned on, and nothing can be pruned or removed
#[test]
fn before_setup_only_streaming_can_be_turned_on_and_nothing_can_be_pruned_or_removed() {
    let page = view(before_setup());
    assert!(!page.switch("Simulator streaming").disabled());
    assert!(page.switch("Agent access").disabled());
    assert!(page.switch("Share with paired Macs").disabled());
    for copy in ["Requires simulator streaming", "Pinned 0.12.0", "Pinned 0.21.12", "Not installed"] {
        assert!(page.shows(copy), "{copy}");
    }
    assert!(page.button("Prune").disabled());
    assert!(page.button("Remove…").disabled());
}

/// ts: installed helpers show their versions, and stale ones can be pruned
#[test]
fn installed_helpers_show_their_versions_and_stale_ones_can_be_pruned() {
    let mut page = view(with_tools(
        streaming(DeviceHostStatus::Stopped),
        tool("0.12.0", &["0.11.0", "0.12.0"], None),
        tool("0.21.12", &[], None),
    ));
    assert!(page.switch("Simulator streaming").on());
    assert!(!page.switch("Agent access").disabled());
    assert!(page.shows("Older versions on disk: 0.11.0"));
    assert!(page.line("Installed").is_some());
    assert!(!page.button("Prune").disabled());
    assert!(!page.button("Remove…").disabled());
    assert!(page.shows("Starts when you open the Simulator tab"));
    page.click("sim-prune-helpers");
    assert_eq!(page.host().commands, [DevicesCommand::PruneHelpers { host_id: None }]);
}

/// ts: while one change is pending every control waits, and errors are announced
#[test]
fn while_one_change_is_pending_every_control_waits_and_errors_are_announced() {
    let mut host = TestHost::with_state(streaming(DeviceHostStatus::Installing));
    host.ui.maintenance.in_progress = true;
    host.ui.maintenance.last_error = Some("npm was not found.".to_owned());
    let page = settings(host);
    for label in ["Simulator streaming", "Agent access", "Share with paired Macs"] {
        assert!(page.switch(label).disabled(), "{label}");
    }
    assert!(page.alerts("npm was not found."));
    assert!(page.shows("Installing helpers…"));
}

/// ts: an unavailable Mac explains why, and a missing state is a read in progress
#[test]
fn an_unavailable_mac_explains_why_and_a_missing_state_is_a_read_in_progress() {
    let mut state = service_state(DeviceHostStatus::Unavailable);
    state.unavailable_reason = Some("Install Xcode to use simulators.".to_owned());
    assert!(view(state).shows("Install Xcode"));
    let mut page = settings(TestHost::default());
    assert!(page.status("Reading simulator settings…"));
    page.update(|host| host.ui.load_error = Some("Could not read.".to_owned()));
    assert!(page.alerts("Could not read."));
}

/// Asks with `key`, checks that nothing ran, then confirms.
fn confirmed(state: DeviceServiceState, key: &str, dialog: &str, confirm: &str) -> Vec<DevicesCommand> {
    let mut page = view(state);
    page.click(key);
    assert!(page.host().commands.is_empty(), "{key} asks before it runs");
    assert!(page.roles("alertdialog").iter().any(|node| node.name.contains(dialog)), "{}", page.outline());
    let button = page.button(confirm);
    page.click(&button.key);
    assert_eq!(page.host().ui.settings_confirm, None);
    page.host().commands.clone()
}

/// ts: downloads and removal each ask before they run
#[test]
fn downloads_and_removal_each_ask_before_they_run() {
    let set_up =
        confirmed(before_setup(), "sim-settings-streaming", "Set up simulator streaming?", "Download and set up");
    assert_eq!(set_up, [DevicesCommand::SetEnabled { enabled: true }]);
    let stopped = || streaming(DeviceHostStatus::Stopped);
    let allow = confirmed(stopped(), "sim-settings-agent-access", "Allow agent access", "Download and allow");
    assert_eq!(allow, [DevicesCommand::SetAgentAccess { enabled: true }]);
    let remove = confirmed(stopped(), "sim-remove-helpers", "Remove simulator tools?", "Remove tools");
    assert_eq!(remove, [DevicesCommand::RemoveHelpers { host_id: None }]);

    // Revoking and sharing download nothing, so they run at once.
    let mut page = view(stopped());
    page.click("sim-settings-streaming");
    page.click("sim-settings-share");
    let off = DevicesCommand::SetEnabled { enabled: false };
    assert_eq!(page.host().commands, [off, DevicesCommand::SetShareWithPairedHosts { enabled: true }]);
    // Cancel runs nothing.
    let mut page = view(stopped());
    page.click("sim-remove-helpers");
    assert_eq!(page.host().ui.settings_confirm, Some(SettingsConfirm::Remove));
    let cancel = page.button("Cancel");
    page.click(&cancel.key);
    assert_eq!((page.host().ui.settings_confirm, page.host().commands.len()), (None, 0));
}

/// ts: sharing with Aiden On The Go is its own switch, off by default and built on streaming
#[test]
fn sharing_with_aiden_on_the_go_is_its_own_switch_off_by_default_and_built_on_streaming() {
    let phones = "Share with Aiden On The Go";
    let before = view(before_setup()).switch(phones);
    assert!(!before.on());
    assert!(before.disabled());

    let sharing = |consent| view(DeviceServiceState { consent, ..streaming(DeviceHostStatus::Ready) });
    let page = sharing(consent(true, false, true, false));
    // Sharing with paired Macs never implies sharing with phones.
    assert!(page.switch("Share with paired Macs").on());
    assert!(!page.switch(phones).on());
    assert!(!page.switch(phones).disabled());
    assert!(page.shows("can’t change simulator settings"));

    let mut shared = sharing(consent(true, false, false, true));
    assert!(shared.switch(phones).on());
    assert!(!shared.switch("Share with paired Macs").on());
    shared.click("sim-settings-mobile-sharing");
    assert_eq!(shared.host().commands, [DevicesCommand::SetMobileSharing { enabled: false }]);
}

/// ts: helper tools fold away when current, and open with the update state when one is waiting
#[test]
fn helper_tools_fold_away_when_current_and_open_with_the_update_state_when_one_is_waiting() {
    let local = |hub: &[&str], agent: &[&str]| {
        let state = streaming(DeviceHostStatus::Ready);
        settings(TestHost::with_state(with_tools(state, tool("0.12.0", hub, None), tool("0.21.12", agent, None))))
    };
    let mut current = local(&["0.12.0"], &["0.21.12"]);
    let fold = current.at("sim-helper-tools-summary").expect("the disclosure");
    assert!(fold.is("collapsed"));
    assert!(fold.name.contains("Up to date") && fold.name.contains("2 pinned packages installed"), "{}", fold.name);
    assert!(!current.has("Prune"));
    // Removing the helpers is destructive, so it never hides inside the fold.
    assert!(current.shows("Remove installed tools"));
    current.click("sim-helper-tools-summary");
    assert!(current.has("Prune"));

    let outdated = local(&["0.11.0"], &[]);
    let open = outdated.at("sim-helper-tools-summary").expect("the disclosure");
    assert!(open.is("expanded"));
    assert!(open.name.contains("Update available") && open.name.contains("Older versions installed"), "{}", open.name);
}

/// Not in the TS suite, which drives the real service (`local_device_host::missing_node…` in
/// `aiden-devices` does that here): a Mac whose setup failed offers Retry on the same page.
#[test]
fn a_failed_setup_offers_retry_and_keeps_consent() {
    let reason =
        "Simulator helpers require Node.js 22 or newer. Install Node.js and make sure node is on PATH, then retry.";
    let mut state = streaming(DeviceHostStatus::Error);
    state.hosts[0].detail = Some(reason.to_owned());
    let mut page = settings(TestHost::with_state(state));
    assert!(page.switch("Simulator streaming").on());
    assert!(page.alerts("Simulator helpers require Node.js 22 or newer"));
    assert!(!page.button("Retry This Mac").disabled());
    page.click("host-update-retry-local");
    assert_eq!(page.host().commands, [DevicesCommand::StartHost { host_id: "local".to_owned() }]);
}

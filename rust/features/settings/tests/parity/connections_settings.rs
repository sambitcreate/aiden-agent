//! port-of: renderer/components/settings/connections-settings.test.tsx

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::remote_access::peer_hosts::{
    self, PEER_ADD_SHEET_KEY, PeerAddDeviceStep, PeerAddRetryTarget, PickedPeerDevice,
};
use aiden_peer::hosts::peer_connections::PeerPairingOutcomeCopy;
use aiden_peer::routes::{PeerRouteKind, PeerRouteOrigin};
use aiden_peer::types::{
    PeerBlockedReason, PeerConnectionState, PeerDiscoveredDevice, PeerDiscoveryState, PeerDiscoveryTailscaleWarning,
    PeerFeedState, PeerHostRouteView, PeerHostStatus, PeerHostView, PeerPairingProgress, PeerSupervisorState,
};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use rune::{Cx, El, col};

use crate::{has_text, states, text_under};

/// 2026-10-03T12:00:00Z.
const NOW: i64 = 1_791_028_800_000;

fn mount(mut host: FakeSettingsHost) -> Harness<FakeSettingsHost> {
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(peer_hosts::page(s, &look))
    }
    host.now = NOW;
    Harness::mount(host, view, (900.0, 1400.0), false)
}

fn device(id: &str, name: &str, platform: &str, requests: bool, paired: bool) -> PeerDiscoveredDevice {
    PeerDiscoveredDevice {
        id: id.to_owned(),
        name: name.to_owned(),
        platform: Some(platform.to_owned()),
        route: PeerRouteKind::Lan,
        pairing_requests: requests,
        paired,
    }
}

fn discovered() -> PeerDiscoveryState {
    PeerDiscoveryState {
        scanning: false,
        devices: vec![
            device("install_open", "Studio Mac", "mac", true, false),
            device("install_closed", "Lab Linux", "linux", false, false),
            device("install_saved", "Office Mac", "mac", true, true),
        ],
        tailscale: None,
    }
}

fn nothing(scanning: bool) -> PeerDiscoveryState {
    PeerDiscoveryState { scanning, devices: Vec::new(), tailscale: None }
}

/// The sheet open at `step`.
fn sheet(step: PeerAddDeviceStep, discovery: PeerDiscoveryState) -> Harness<FakeSettingsHost> {
    replacing(step, discovery, None)
}

fn replacing(
    step: PeerAddDeviceStep,
    discovery: PeerDiscoveryState,
    replace: Option<PickedPeerDevice>,
) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost { peer_discovery: discovery, ..FakeSettingsHost::new(SettingsSection::PeerHosts) };
    let ui = &mut host.ui.remote.peers;
    ui.add_sheet = Some(step);
    ui.add_dialog.open = true;
    ui.replace_host = replace;
    mount(host)
}

/// The accessible names of the buttons that can be pressed.
fn buttons(h: &Harness<FakeSettingsHost>) -> Vec<String> {
    h.all_by_role("button")
        .into_iter()
        .filter(|node| !states(h, node.key()).iter().any(|state| state == "disabled"))
        .filter_map(|node| node.name().map(str::to_owned))
        .collect()
}

fn offers(h: &Harness<FakeSettingsHost>, name: &str) -> bool {
    buttons(h).iter().any(|button| button == name)
}

/// What the nodes with `role` read, joined.
fn read(h: &Harness<FakeSettingsHost>, role: &str) -> String {
    h.all_by_role(role).iter().map(|node| text_under(h, node)).collect::<Vec<_>>().join(" ")
}

fn waiting(progress: Option<PeerPairingProgress>) -> PeerAddDeviceStep {
    PeerAddDeviceStep::Waiting {
        attempt_id: "attempt_0001".to_owned(),
        method: "request".to_owned(),
        name: Some("Studio Mac".to_owned()),
        progress,
    }
}

/// ts: the device list offers Connect only to devices taking requests and nothing for paired ones
#[test]
fn the_device_list_offers_connect_only_to_devices_taking_requests_and_nothing_for_paired_ones() {
    let h = sheet(PeerAddDeviceStep::Choose, discovered());
    let names = buttons(&h);
    assert!(offers(&h, "Connect to Studio Mac"), "{names:?}");
    assert!(!offers(&h, "Connect to Lab Linux"), "{names:?}");
    assert!(offers(&h, "Enter setup code for Lab Linux"), "{names:?}");
    assert!(!names.iter().any(|name| name.ends_with("Office Mac")), "a paired device cannot be paired twice");
    // The manual paths stay available whatever was found.
    assert!(offers(&h, "Enter setup code") && offers(&h, "Paste pairing link"), "{names:?}");
}

/// ts: while searching with nothing found yet, the sheet says so and cannot restart the scan
#[test]
fn while_searching_with_nothing_found_yet_the_sheet_says_so_and_cannot_restart_the_scan() {
    let h = sheet(PeerAddDeviceStep::Choose, nothing(true));
    assert!(read(&h, "status").contains("Searching"));
    assert!(!offers(&h, "Search again"));
    assert!(offers(&sheet(PeerAddDeviceStep::Choose, nothing(false)), "Search again"));
}

/// ts: an empty scan explains a failed Tailscale read but an empty tailnet does not
#[test]
fn an_empty_scan_explains_a_failed_tailscale_read_but_an_empty_tailnet_does_not() {
    let warning = PeerDiscoveryTailscaleWarning { status: "unavailable".to_owned(), reason: "timed-out".to_owned() };
    let failed = sheet(
        PeerAddDeviceStep::Choose,
        PeerDiscoveryState { scanning: false, devices: Vec::new(), tailscale: Some(warning) },
    );
    assert!(has_text(&failed, "No computers found"));
    assert!(has_text(&failed, "Tailscale didn't respond in time"));
    assert!(offers(&failed, "Search again"));
    let empty = sheet(PeerAddDeviceStep::Choose, nothing(false));
    assert!(!has_text(&empty, "respond in time") && !has_text(&empty, "device list"));
}

/// ts: re-pairing lists the replaced host and lets it be connected again
#[test]
fn re_pairing_lists_the_replaced_host_and_lets_it_be_connected_again() {
    let saved = PickedPeerDevice { id: "install_saved".to_owned(), name: "Office Mac".to_owned() };
    let h = replacing(PeerAddDeviceStep::Choose, discovered(), Some(saved));
    assert!(offers(&h, "Connect to Office Mac"));
    assert!(!offers(&h, "Connect to Studio Mac"));
}

/// ts: while waiting for the other device, the match code is shown grouped with its countdown
#[test]
fn while_waiting_for_the_other_device_the_match_code_is_shown_grouped_with_its_countdown() {
    let h = sheet(
        waiting(Some(PeerPairingProgress {
            attempt_id: "attempt_0001".to_owned(),
            match_code: "042917".to_owned(),
            expires_at: "2026-10-03T12:01:30.000Z".to_owned(),
        })),
        discovered(),
    );
    let code = h.by_key("peer-pairing-match-code").expect("the match code");
    assert_eq!(code.name(), Some("Match code 0 4 2 9 1 7"));
    assert_eq!(code.info.text.as_deref(), Some("042 917"));
    assert_eq!(read(&h, "timer"), "Expires in 1:30");
    assert!(has_text(&h, "Studio Mac shows this code"));
}

/// ts: before the code exists, waiting is announced without a code
#[test]
fn before_the_code_exists_waiting_is_announced_without_a_code() {
    let h = sheet(waiting(None), discovered());
    assert!(h.by_key("peer-pairing-match-code").is_none() && !has_text(&h, "Match code"));
    assert!(read(&h, "status").contains("Asking Studio Mac"));
    assert_eq!(
        h.by_key(PEER_ADD_SHEET_KEY).and_then(|node| node.name().map(str::to_owned)).as_deref(),
        Some("Pairing…")
    );
}

/// ts: a setup code for a discovered device needs no address; a typed one does
#[test]
fn a_setup_code_for_a_discovered_device_needs_no_address_a_typed_one_does() {
    let device = PickedPeerDevice { id: "install_closed".to_owned(), name: "Lab Linux".to_owned() };
    let h = sheet(PeerAddDeviceStep::Setup { device: Some(device) }, discovered());
    assert!(!has_text(&h, "Computer address"));
    let mut h = sheet(PeerAddDeviceStep::Setup { device: None }, discovered());
    assert!(has_text(&h, "Computer address"));
    // Pair stays off until the fields are filled.
    assert!(!offers(&h, "Pair"));
    h.update(|s, _| {
        let ui = &mut s.ui.remote.peers;
        ui.setup_address = rune::TextEdit::new("studio-mac.example.ts.net");
        ui.setup_code = rune::TextEdit::new("ABCD-EFGH-JKLM");
    });
    assert!(offers(&h, "Pair"));
}

/// ts: a failed attempt is announced with a way back
#[test]
fn a_failed_attempt_is_announced_with_a_way_back() {
    let copy = PeerPairingOutcomeCopy {
        title: "Request declined".to_owned(),
        message: "The other device declined this request.".to_owned(),
    };
    let mut h = sheet(PeerAddDeviceStep::Failed { copy, retry: PeerAddRetryTarget::Choose }, discovered());
    assert_eq!(read(&h, "alert"), "Request declined The other device declined this request.");
    assert!(offers(&h, "Back"));
    h.click("peer-failed-back");
    assert_eq!(h.state().ui.remote.peers.add_sheet, Some(PeerAddDeviceStep::Choose));
}

fn host(enabled: bool) -> PeerHostView {
    PeerHostView {
        id: "install_studio".to_owned(),
        name: "Studio Mac".to_owned(),
        enabled,
        state: if enabled { PeerConnectionState::Disconnected } else { PeerConnectionState::Disabled },
        features: Vec::new(),
        capabilities: Vec::new(),
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    }
}

fn status(state: PeerSupervisorState, feed: PeerFeedState, stale: bool) -> PeerHostStatus {
    PeerHostStatus {
        host_id: "install_studio".to_owned(),
        generation: 1,
        state,
        feed,
        stale,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

fn listed(view: PeerHostView, status: Option<PeerHostStatus>) -> Harness<FakeSettingsHost> {
    mount(FakeSettingsHost {
        peers: Ok(vec![view]),
        peer_statuses: status.into_iter().collect(),
        ..FakeSettingsHost::new(SettingsSection::PeerHosts)
    })
}

/// ts: a paired host row offers the action its state calls for
#[test]
fn a_paired_host_row_offers_the_action_its_state_calls_for() {
    let in_state = |state| listed(host(true), Some(status(state, PeerFeedState::Off, false)));
    let revoked = in_state(PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth });
    assert!(offers(&revoked, "Re-pair Studio Mac") && !offers(&revoked, "Reconnect Studio Mac"));

    let retrying = in_state(PeerSupervisorState::Backoff { attempt: 2, retry_at: NOW + 5_000 });
    assert!(offers(&retrying, "Reconnect Studio Mac") && !offers(&retrying, "Re-pair Studio Mac"));

    let connected = in_state(PeerSupervisorState::Connected { since: NOW });
    assert!(!offers(&connected, "Reconnect Studio Mac") && !offers(&connected, "Re-pair Studio Mac"));
    // The switch and the menu are always there.
    assert!(connected.by_role("switch", "Control Studio Mac").is_some());
    assert!(offers(&connected, "More for Studio Mac"));
}

/// ts: a turned-off host shows its switch off and offers no reconnect
#[test]
fn a_turned_off_host_shows_its_switch_off_and_offers_no_reconnect() {
    let h = listed(host(false), None);
    let switch = h.by_role("switch", "Control Studio Mac").expect("the switch");
    assert!(!states(&h, switch.key()).iter().any(|state| state == "checked"));
    assert!(!offers(&h, "Reconnect Studio Mac"));
    assert!(crate::texts(&h).iter().any(|text| text == "Off"));
}

/// ts: transport connection stays syncing until the host feed is live
#[test]
fn transport_connection_stays_syncing_until_the_host_feed_is_live() {
    let view = || PeerHostView {
        routes: Some(vec![PeerHostRouteView {
            id: "route_lan".to_owned(),
            kind: PeerRouteKind::Lan,
            origin: PeerRouteOrigin::Paired,
            active: true,
        }]),
        active_route_kind: Some(PeerRouteKind::Lan),
        ..host(true)
    };
    let connected =
        |feed, stale| listed(view(), Some(status(PeerSupervisorState::Connected { since: NOW }, feed, stale)));
    let ready = |h: &Harness<FakeSettingsHost>| crate::texts(h).iter().any(|text| text == "Ready");

    let syncing = connected(PeerFeedState::Syncing, true);
    assert!(has_text(&syncing, "Syncing chats") && has_text(&syncing, "Local network"));
    assert!(!ready(&syncing));
    assert!(ready(&connected(PeerFeedState::Live, false)));
    assert!(has_text(&connected(PeerFeedState::Unsupported, true), "Access unavailable"));
}

/// ts: a failed initial paired-computer read offers retry instead of a false empty state
#[test]
fn a_failed_initial_paired_computer_read_offers_retry_instead_of_a_false_empty_state() {
    let mut h = mount(FakeSettingsHost {
        peers: Err("Storage locked".to_owned()),
        ..FakeSettingsHost::new(SettingsSection::PeerHosts)
    });
    assert!(read(&h, "alert").contains("Couldn't load paired computers"));
    assert!(offers(&h, "Try again"));
    assert!(!has_text(&h, "No computers yet"));
    h.click("peer-hosts-retry");
    assert_eq!(h.state().peer_refreshes, 1, "Try again reads the list again");
}

/// rust-only: a paired host row says when it last synced, on this computer's clock
#[test]
fn a_paired_host_row_says_when_it_last_synced_on_this_computers_clock() {
    let synced = PeerHostStatus {
        last_synced_at: Some(NOW + 5_000),
        ..status(PeerSupervisorState::Connected { since: NOW }, PeerFeedState::Live, false)
    };
    let h = listed(host(true), Some(synced));
    assert!(has_text(&h, "Last synced 10/3/2026, 12:00:05 PM"), "{:?}", crate::texts(&h));
    let never = listed(host(true), Some(status(PeerSupervisorState::Disabled, PeerFeedState::Off, true)));
    assert!(!has_text(&never, "Last synced"));
}

/// rust-only: Connections says who decides what this computer may do
#[test]
fn connections_says_who_decides_what_this_computer_may_do() {
    let h = listed(host(true), None);
    assert!(has_text(&h, "The other computer decides what this Mac may do, and can remove its access at any time."));
}

/// The row menu open, `failure` being what a change answers.
fn menu_open(failure: Option<&str>) -> Harness<FakeSettingsHost> {
    let view = PeerHostView {
        routes: Some(vec![PeerHostRouteView {
            id: "route_learned".to_owned(),
            kind: PeerRouteKind::Lan,
            origin: PeerRouteOrigin::Learned,
            active: true,
        }]),
        has_suppressed_routes: Some(true),
        ..host(true)
    };
    let mut h = listed(view, None);
    if let Some(failure) = failure {
        h.update(|s, _| s.peer_change = Err(failure.to_owned()));
    }
    h.click("peer-more-trigger-install_studio");
    h.settle();
    h
}

fn choose(h: &mut Harness<FakeSettingsHost>, item: &str) {
    h.click(&format!("peer-host-menu-install_studio-{item}"));
    h.settle();
}

/// rust-only: removing a learned route and forgetting a computer keep asking until they work
#[test]
fn removing_a_learned_route_and_forgetting_a_computer_keep_asking_until_they_work() {
    for (item, dialog, confirm, says, fallback, change) in [
        (
            "route:route_learned",
            "Remove learned route?",
            "peer-remove-route-actions-confirm",
            "Stops using this route until you choose Restore learned routes.",
            "Couldn't remove this route.",
            "remove route install_studio route_learned",
        ),
        (
            "forget",
            "Forget Studio Mac?",
            "peer-forget-actions-confirm",
            "This Mac deletes its saved access and stops showing that computer's chats.",
            "Couldn't forget that computer.",
            "remove install_studio",
        ),
    ] {
        let mut h = menu_open(Some(""));
        choose(&mut h, item);
        assert!(h.by_role("alertdialog", dialog).is_some(), "{dialog}");
        assert!(has_text(&h, says), "{:?}", crate::texts(&h));
        h.click(confirm);
        h.settle();
        assert_eq!(h.state().errors(), [fallback]);
        assert!(h.by_role("alertdialog", dialog).is_some(), "{dialog} stays open to try again");
        h.update(|s, _| s.peer_change = Ok(()));
        h.click(confirm);
        h.settle();
        assert!(h.by_role("alertdialog", dialog).is_none(), "{dialog} closes once it worked");
        assert_eq!(h.state().peer_changes, [change, change]);
    }
}

/// rust-only: changes to a paired computer that fail without a reason still say what failed
#[test]
fn changes_to_a_paired_computer_that_fail_without_a_reason_still_say_what_failed() {
    let mut h = menu_open(Some(""));
    choose(&mut h, "restore_routes");
    let toggle = h.by_role("switch", "Control Studio Mac").expect("the switch");
    h.click_node(&toggle);
    h.update(|s, _| s.peer_change = Err("Storage locked".to_owned()));
    h.click_node(&toggle);
    assert_eq!(h.state().errors(), ["Couldn't restore routes.", "Couldn't change this connection.", "Storage locked"]);
}

/// rust-only: Rename locally saves on Return, and a failure goes away once the name is edited
#[test]
fn rename_locally_saves_on_return_and_a_failure_goes_away_once_the_name_is_edited() {
    let mut h = menu_open(Some(""));
    choose(&mut h, "rename");
    h.update(|s, _| s.ui.remote.peers.rename_draft = rune::TextEdit::new("Studio"));
    h.focus(peer_hosts::PEER_RENAME_INPUT_KEY);
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().peer_changes, ["rename install_studio Studio"]);
    assert_eq!(read(&h, "alert"), "Couldn't rename this device.");
    h.update(|s, _| {
        s.ui.remote.peers.rename_draft = rune::TextEdit::new("Studio 2");
        s.peer_change = Ok(());
    });
    assert_eq!(read(&h, "alert"), "");
    h.press("Enter");
    h.settle();
    assert!(h.by_role("dialog", "Rename locally").is_none(), "saved, so it closes");
}

/// rust-only: a paired computer's menu can be walked with the arrow keys
#[test]
fn a_paired_computers_menu_can_be_walked_with_the_arrow_keys() {
    let mut h = menu_open(None);
    h.press("Down");
    h.press("Down");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().ui.remote.peers.add_sheet, Some(PeerAddDeviceStep::Choose), "Re-pair… is the second item");
}

//! port-of: renderer/lib/peer-connections.test.ts

use aiden_peer::hosts::freeze_notice::{HostFreezeNoticeTracker, peer_host_freeze_notice};
use aiden_peer::hosts::peer_connections::{
    PeerConnectionTone, merge_peer_host_status, mint_peer_pairing_attempt_id, peer_discovered_rows,
    peer_host_presentation, peer_local_name_error, peer_pairing_outcome_copy,
};
use aiden_peer::routes::{PeerRouteKind, PeerRouteOrigin};
use aiden_peer::types::{
    PeerBlockedReason, PeerConnectionFailure, PeerConnectionState, PeerDiscoveredDevice, PeerFeedState,
    PeerHostEventLoopStall, PeerHostRouteView, PeerHostStatus, PeerHostView, PeerPairingFailure, PeerSupervisorState,
    peer_pairing_attempt_id,
};

const NOW: i64 = 1_791_028_800_000; // 2026-10-03T12:00:00.000Z

fn host(f: impl FnOnce(&mut PeerHostView)) -> PeerHostView {
    let mut h = PeerHostView {
        id: "install_studio".to_owned(),
        name: "Studio Mac".to_owned(),
        enabled: true,
        state: PeerConnectionState::Disconnected,
        features: Vec::new(),
        capabilities: Vec::new(),
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    };
    f(&mut h);
    h
}

fn status(state: PeerSupervisorState, generation: u64, host_id: &str) -> PeerHostStatus {
    PeerHostStatus {
        host_id: host_id.to_owned(),
        generation,
        state,
        feed: PeerFeedState::Off,
        stale: false,
        last_synced_at: None,
        failure: None,
        last_event_loop_stall: None,
    }
}

fn device(id: &str, f: impl FnOnce(&mut PeerDiscoveredDevice)) -> PeerDiscoveredDevice {
    let mut d = PeerDiscoveredDevice {
        id: id.to_owned(),
        name: id.to_owned(),
        platform: None,
        route: PeerRouteKind::Lan,
        pairing_requests: true,
        paired: false,
    };
    f(&mut d);
    d
}

/// ts: a turned-off host reads as off whatever its last supervisor status was
#[test]
fn a_turned_off_host_reads_as_off_whatever_its_last_supervisor_status_was() {
    let view = peer_host_presentation(
        &host(|h| h.enabled = false),
        Some(&status(PeerSupervisorState::Connected { since: NOW }, 1, "install_studio")),
        NOW,
    );
    assert_eq!(view.label, "Off");
    assert!(!view.can_reconnect);
    assert!(!view.needs_repair);
}

/// ts: a backoff counts down to the next retry and offers reconnecting now
#[test]
fn a_backoff_counts_down_to_the_next_retry_and_offers_reconnecting_now() {
    let backoff = status(PeerSupervisorState::Backoff { attempt: 3, retry_at: NOW + 12_400 }, 1, "install_studio");
    let view = peer_host_presentation(&host(|_| {}), Some(&backoff), NOW);
    assert_eq!(view.tone, PeerConnectionTone::Warning);
    assert!(view.can_reconnect);
    assert!(view.detail.as_deref().unwrap_or_default().contains("13 seconds"));
    let overdue = peer_host_presentation(&host(|_| {}), Some(&backoff), NOW + 60_000);
    let detail = overdue.detail.as_deref().unwrap_or_default();
    assert!(detail.contains("1 second") && !detail.contains("1 seconds"));
}

/// ts: only re-pairing is offered once access was revoked or the identity changed
#[test]
fn only_re_pairing_is_offered_once_access_was_revoked_or_the_identity_changed() {
    for reason in [PeerBlockedReason::Auth, PeerBlockedReason::IdentityChanged] {
        let view = peer_host_presentation(
            &host(|_| {}),
            Some(&status(PeerSupervisorState::Blocked { reason }, 1, "install_studio")),
            NOW,
        );
        assert_eq!(view.tone, PeerConnectionTone::Red);
        assert!(view.needs_repair);
        assert!(!view.can_reconnect);
    }
    let protocol = peer_host_presentation(
        &host(|_| {}),
        Some(&status(PeerSupervisorState::Blocked { reason: PeerBlockedReason::Protocol }, 1, "install_studio")),
        NOW,
    );
    assert!(!protocol.needs_repair);
    assert!(protocol.can_reconnect);
}

/// ts: before the first status, the registry state decides and a live status overrides it
#[test]
fn before_the_first_status_the_registry_state_decides_and_a_live_status_overrides_it() {
    assert_eq!(
        peer_host_presentation(&host(|h| h.state = PeerConnectionState::Connected), None, NOW).tone,
        PeerConnectionTone::Green
    );
    assert!(peer_host_presentation(&host(|h| h.state = PeerConnectionState::Unavailable), None, NOW).can_reconnect);
    assert_eq!(
        peer_host_presentation(
            &host(|h| h.state = PeerConnectionState::Connected),
            Some(&status(PeerSupervisorState::Connecting { attempt: 1 }, 1, "install_studio")),
            NOW,
        )
        .label,
        "Connecting"
    );
}

/// ts: status broadcasts never move a host back to an older generation
#[test]
fn status_broadcasts_never_move_a_host_back_to_an_older_generation() {
    let newer = status(PeerSupervisorState::Connected { since: NOW }, 5, "install_studio");
    let older = status(PeerSupervisorState::Backoff { attempt: 1, retry_at: NOW }, 4, "install_studio");
    let other = status(PeerSupervisorState::Connecting { attempt: 1 }, 1, "install_other");

    let mut statuses = merge_peer_host_status(None, newer);
    statuses = merge_peer_host_status(Some(&statuses), older);
    statuses = merge_peer_host_status(Some(&statuses), other);
    assert!(matches!(
        statuses.iter().find(|e| e.host_id == "install_studio").map(|e| &e.state),
        Some(PeerSupervisorState::Connected { .. })
    ));
    assert_eq!(statuses.len(), 2);

    let later = status(PeerSupervisorState::Blocked { reason: PeerBlockedReason::Auth }, 6, "install_studio");
    let updated = merge_peer_host_status(Some(&statuses), later);
    assert!(matches!(
        updated.iter().find(|e| e.host_id == "install_studio").map(|e| &e.state),
        Some(PeerSupervisorState::Blocked { .. })
    ));
}

/// ts: a cancelled attempt needs no message and every other ending explains itself
#[test]
fn a_cancelled_attempt_needs_no_message_and_every_other_ending_explains_itself() {
    assert_eq!(peer_pairing_outcome_copy(&PeerPairingFailure::Cancelled), None);
    for outcome in [
        PeerPairingFailure::Denied,
        PeerPairingFailure::Expired,
        PeerPairingFailure::Closed,
        PeerPairingFailure::Unsupported,
        PeerPairingFailure::InvalidCode,
        PeerPairingFailure::RateLimited { retry_after_seconds: None },
    ] {
        let copy = peer_pairing_outcome_copy(&outcome).expect("copy");
        assert!(!copy.title.is_empty() && !copy.message.is_empty());
    }
    assert!(peer_pairing_outcome_copy(&PeerPairingFailure::Closed).unwrap().message.contains("setup code"));
    assert!(peer_pairing_outcome_copy(&PeerPairingFailure::Unsupported).unwrap().message.contains("setup code"));
    assert_eq!(
        peer_pairing_outcome_copy(&PeerPairingFailure::Failed {
            message: "A different device answered this request.".to_owned()
        })
        .unwrap()
        .message,
        "A different device answered this request."
    );
}

/// ts: a rate limit names a readable wait
#[test]
fn a_rate_limit_names_a_readable_wait() {
    assert!(
        peer_pairing_outcome_copy(&PeerPairingFailure::RateLimited { retry_after_seconds: Some(1) })
            .unwrap()
            .message
            .contains("1 second.")
    );
    assert!(
        peer_pairing_outcome_copy(&PeerPairingFailure::RateLimited { retry_after_seconds: Some(45) })
            .unwrap()
            .message
            .contains("45 seconds")
    );
    assert!(
        peer_pairing_outcome_copy(&PeerPairingFailure::RateLimited { retry_after_seconds: Some(90) })
            .unwrap()
            .message
            .contains("2 minutes")
    );
}

/// ts: discovered devices offer a request only when it can be answered, and never pair twice
#[test]
fn discovered_devices_offer_a_request_only_when_it_can_be_answered_and_never_pair_twice() {
    let rows = peer_discovered_rows(
        &[
            device("install_open", |_| {}),
            device("install_closed", |d| d.pairing_requests = false),
            device("install_saved", |d| d.paired = true),
        ],
        None,
    );
    let find = |id: &str| rows.iter().find(|r| r.device.id == id).unwrap();
    assert_eq!((find("install_open").connect, find("install_open").setup_code), (true, true));
    assert_eq!((find("install_closed").connect, find("install_closed").setup_code), (false, true));
    assert_eq!((find("install_saved").connect, find("install_saved").setup_code), (false, false));
}

/// ts: re-pairing lists only the host being replaced, even though it is already paired
#[test]
fn re_pairing_lists_only_the_host_being_replaced_even_though_it_is_already_paired() {
    let rows = peer_discovered_rows(
        &[device("install_saved", |d| d.paired = true), device("install_open", |_| {})],
        Some("install_saved"),
    );
    let tuples: Vec<_> = rows.iter().map(|r| (r.device.id.as_str(), r.connect, r.setup_code)).collect();
    assert_eq!(tuples, vec![("install_saved", true, true)]);
}

/// ts: local names are measured in Unicode characters, as main measures them
#[test]
fn local_names_are_measured_in_unicode_characters_as_main_measures_them() {
    assert_eq!(peer_local_name_error("   "), Some("Enter a name."));
    assert_eq!(peer_local_name_error(&"\u{1F5A5}".repeat(80)), None);
    assert!(peer_local_name_error(&"\u{1F5A5}".repeat(81)).is_some());
    assert_eq!(peer_local_name_error("\u{1F469}\u{200D}\u{1F4BB} desk"), None);
    assert_eq!(peer_local_name_error("Studio   upstairs"), None);
    assert!(peer_local_name_error("Studio\u{0007}").is_some());
}

/// ts: attempt IDs are fresh and accepted by main
#[test]
fn attempt_ids_are_fresh_and_accepted_by_main() {
    let first = mint_peer_pairing_attempt_id();
    assert_eq!(peer_pairing_attempt_id(&first).unwrap(), first);
    assert_ne!(mint_peer_pairing_attempt_id(), first);
}

/// ts: connection recovery names the failing step and suggests actions for the route it could have used
#[test]
fn connection_recovery_names_the_failing_step_and_suggests_actions_for_the_route_it_could_have_used() {
    let mut backoff = status(PeerSupervisorState::Backoff { attempt: 2, retry_at: NOW + 5_000 }, 1, "install_studio");

    backoff.failure = Some(PeerConnectionFailure::Dns);
    let dns =
        peer_host_presentation(&host(|h| h.active_route_kind = Some(PeerRouteKind::Tailscale)), Some(&backoff), NOW);
    let d = dns.detail.unwrap();
    assert!(d.contains("resolve") && d.contains("address"));
    assert!(d.contains("Tailscale") && d.contains("same tailnet"));

    backoff.failure = Some(PeerConnectionFailure::Network);
    let network =
        peer_host_presentation(&host(|h| h.active_route_kind = Some(PeerRouteKind::Lan)), Some(&backoff), NOW);
    let d = network.detail.unwrap();
    assert!(d.contains("no network route"));
    assert!(d.contains("Local Network permission"));

    backoff.failure = Some(PeerConnectionFailure::Refused);
    let refused = peer_host_presentation(&host(|_| {}), Some(&backoff), NOW);
    let d = refused.detail.unwrap();
    assert!(d.contains("refused") && d.contains("Open Aiden") && d.contains("Control this device"));

    backoff.failure = Some(PeerConnectionFailure::Timeout);
    let timeout = peer_host_presentation(&host(|_| {}), Some(&backoff), NOW);
    assert!(timeout.detail.unwrap().contains("didn't respond in time"));
    assert!(!timeout.needs_repair);

    let two_routes = host(|h| {
        h.active_route_kind = Some(PeerRouteKind::Lan);
        h.routes = Some(vec![
            PeerHostRouteView {
                id: "lan".to_owned(),
                kind: PeerRouteKind::Lan,
                origin: PeerRouteOrigin::Paired,
                active: true,
            },
            PeerHostRouteView {
                id: "tailnet".to_owned(),
                kind: PeerRouteKind::Tailscale,
                origin: PeerRouteOrigin::Learned,
                active: false,
            },
        ]);
    });
    backoff.failure = Some(PeerConnectionFailure::Network);
    let mixed = peer_host_presentation(&two_routes, Some(&backoff), NOW);
    let d = mixed.detail.unwrap();
    assert!(d.contains("same network or Tailscale"));
    assert!(!d.contains("Local Network permission") && !d.contains("same tailnet"));
}

fn stall(detected_at: &str, duration_ms: f64, load_average: Option<f64>) -> PeerHostEventLoopStall {
    PeerHostEventLoopStall {
        detected_at: detected_at.to_owned(),
        duration_ms,
        load_average,
        cpu_count: 8,
        clock_ahead_ms: 0,
    }
}

/// `new Date(NOW + offset).toISOString()`, for offsets within the hour before or after.
fn iso(offset_ms: i64) -> String {
    let (hour, ms) = if offset_ms < 0 { (11, offset_ms + 3_600_000) } else { (12, offset_ms) };
    format!("2026-10-03T{hour}:{:02}:{:02}.{:03}Z", ms / 60_000, ms / 1_000 % 60, ms % 1_000)
}

/// ts: host freeze notice distinguishes CPU overload from a busy Aiden main process and enforces 5-minute freshness
#[test]
fn host_freeze_notice_distinguishes_cpu_overload_from_a_busy_app_and_enforces_five_minutes() {
    let studio = host(|_| {});
    let said = |stall: PeerHostEventLoopStall| {
        peer_host_freeze_notice(&studio, Some(&stall), NOW).map(|notice| (notice.title, notice.description))
    };
    let text = |stall: PeerHostEventLoopStall| said(stall).unwrap().1;
    let at = iso(-10_000);
    assert_eq!(
        said(stall(&at, 6_000.0, Some(14.2))),
        Some((
            "Studio Mac briefly froze".to_owned(),
            "Studio Mac was unresponsive for 6 seconds because the host CPU was overloaded (load 14.2 across 8 cores)."
                .to_owned()
        ))
    );
    let one_core = PeerHostEventLoopStall { cpu_count: 1, ..stall(&at, 12_300.0, Some(2.0)) };
    assert_eq!(
        text(one_core),
        "Studio Mac was unresponsive for 13 seconds because the host CPU was overloaded (load 2.0 across 1 core)."
    );
    let busy = "Studio Mac was unresponsive for 5.5 seconds because the Aiden main process was busy.";
    for load in [None, Some(3.1), Some(8.0)] {
        assert_eq!(text(stall(&at, 5_500.0, load)), busy);
    }
    // The same number whether the last tenth is there or not (main says 7 seconds here).
    assert!(text(stall(&at, 6_020.0, None)).contains("for 6 seconds because"));

    assert_eq!(peer_host_freeze_notice(&studio, None, NOW), None);
    assert_eq!(said(stall(&at, 4_999.0, None)), None);
    assert!(said(stall(&iso(-300_000), 5_000.0, None)).is_some());
    assert_eq!(said(stall(&iso(-300_001), 6_000.0, None)), None);
}

/// rust-only (main reads the other computer's time on its own clock, peer-connections.ts): the five
/// minutes are the same for a computer whose clock is ahead or behind.
#[test]
fn a_pause_is_as_old_as_it_is_whatever_the_other_computers_clock_says() {
    let studio = host(|_| {});
    for ahead in [-20 * 60_000, 0, 20 * 60_000] {
        let said = |age_ms: i64| {
            let paused = PeerHostEventLoopStall { clock_ahead_ms: ahead, ..stall(&iso(ahead - age_ms), 6_000.0, None) };
            peer_host_freeze_notice(&studio, Some(&paused), NOW).is_some()
        };
        assert_eq!((said(10_000), said(6 * 60_000)), (true, false), "a clock {ahead} ms ahead");
    }
}

/// ts: host freeze tracker emits at most one warning per (hostId, detectedAt) key
#[test]
fn host_freeze_tracker_emits_at_most_one_warning_for_each_pause_of_a_host() {
    let mut tracker = HostFreezeNoticeTracker::default();
    let hosts = [
        host(|_| {}),
        host(|h| {
            h.id = "install_lab".to_owned();
            h.name = "Lab Linux".to_owned();
        }),
    ];
    let connected = |id: &str, stall: PeerHostEventLoopStall| PeerHostStatus {
        feed: PeerFeedState::Live,
        last_event_loop_stall: Some(stall),
        ..status(PeerSupervisorState::Connected { since: NOW }, 2, id)
    };
    let mut keys = |statuses: &[PeerHostStatus], now: i64| -> Vec<String> {
        tracker.collect(&hosts, statuses, now).into_iter().map(|notice| notice.key).collect()
    };
    let first = stall(&iso(-20_000), 5_500.0, Some(12.0));
    let studio = connected("install_studio", first.clone());
    let lab = connected("install_lab", first.clone());

    // Nothing is said while the computer is still away.
    let away = PeerHostStatus { state: PeerSupervisorState::Connecting { attempt: 2 }, ..studio.clone() };
    assert_eq!(keys(&[away], NOW), Vec::<String>::new());
    assert_eq!(keys(std::slice::from_ref(&studio), NOW), [format!("install_studio:{}", first.detected_at)]);
    assert_eq!(keys(std::slice::from_ref(&studio), NOW + 5_000), Vec::<String>::new());
    assert_eq!(keys(&[studio, lab.clone()], NOW + 10_000), [format!("install_lab:{}", first.detected_at)]);
    let later = connected("install_studio", stall(&iso(15_000), 7_000.0, None));
    assert_eq!(keys(&[later.clone(), lab], NOW + 20_000), [format!("install_studio:{}", iso(15_000))]);

    let view = peer_host_presentation(&hosts[0], Some(&later), NOW + 20_000);
    assert_eq!((view.label.as_str(), view.tone), ("Ready", PeerConnectionTone::Green));
    assert!(view.detail.unwrap().contains("Aiden main process was busy"));
    assert_eq!(peer_host_presentation(&hosts[0], Some(&later), NOW + 400_000).detail, None);

    // While it is tried again after a timeout the reason takes the place of the advice.
    let retrying = |failure| {
        let backoff = PeerHostStatus {
            state: PeerSupervisorState::Backoff { attempt: 1, retry_at: NOW + 23_000 },
            failure: Some(failure),
            ..later.clone()
        };
        peer_host_presentation(&hosts[0], Some(&backoff), NOW + 20_000).detail.unwrap()
    };
    assert_eq!(
        retrying(PeerConnectionFailure::Timeout),
        "Studio Mac was unresponsive for 7 seconds because the Aiden main process was busy. Trying again in 3 seconds."
    );
    assert!(retrying(PeerConnectionFailure::Refused).starts_with("The other computer refused the connection."));
}

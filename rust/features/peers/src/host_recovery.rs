//! Why a chat on a paired computer can't be followed right now, what is kept, and the next step
//! (W3-4). The title and button words are `RemoteHostStatusRow`'s; the cause is
//! `peerHostPresentation`'s, so a chat and Settings → Connections explain a fault the same way.

use aiden_peer::hosts::host_chat_adapter::HostAvailability;
use aiden_peer::hosts::peer_connections::{peer_connection_recovery, peer_host_presentation};
use aiden_peer::hosts::sidebar_remote_groups::SidebarHost;
use aiden_peer::types::{PeerBlockedReason, PeerHostStatus, PeerHostView, PeerSupervisorState};
use aiden_shell::recovery::{RecoveryAction, RecoveryNotice, RecoveryStep};

/// The Settings section that manages paired computers (`SettingsSection::PeerHosts.id()`).
pub const CONNECTIONS_SECTION: &str = "peerHosts";

/// What went wrong with a paired computer, from its live connection. `None` when the connection
/// does not explain it (the caller falls back to the availability's own words).
pub fn host_fault_cause(host: &PeerHostView, status: Option<&PeerHostStatus>) -> Option<String> {
    match &status?.state {
        PeerSupervisorState::Blocked { .. } => peer_host_presentation(host, status, 0).detail,
        // Without the retry countdown: the chat's card is not redrawn every second.
        PeerSupervisorState::Backoff { .. } => Some(peer_connection_recovery(host, status.and_then(|s| s.failure))),
        _ => None,
    }
}

/// The card above the composer while the chat's computer is offline or blocked, or `None` while it
/// is reachable. `cause` is [`host_fault_cause`]'s answer; `has_transcript` is whether this
/// computer holds any of the chat's messages.
pub fn host_recovery_notice(
    host: &SidebarHost,
    cause: Option<String>,
    has_transcript: bool,
    reconnecting: bool,
) -> Option<RecoveryNotice> {
    let label = &host.label;
    let reconnect = || {
        RecoveryStep::new(RecoveryAction::Reconnect)
            .label(format!("Reconnect to {label}"))
            .key(format!("remote-status-reconnect-{}", host.id))
            .disabled(reconnecting)
    };
    let (title, fallback, primary, more) = match (host.availability, host.blocked_reason) {
        (HostAvailability::Offline, _) => (
            format!("{label} · Offline"),
            format!("{label} isn’t answering. Check that it is awake, running Aiden and on the same network."),
            reconnect(),
            None,
        ),
        // Pairing again can't fix a version mismatch; updating and reconnecting does.
        (HostAvailability::Blocked, Some(PeerBlockedReason::Protocol)) => (
            format!("{label} · Update needed"),
            "The two devices run incompatible versions of Aiden. Update both, then reconnect.".to_owned(),
            reconnect(),
            Some(
                RecoveryStep::new(RecoveryAction::OpenSettings(CONNECTIONS_SECTION))
                    .label("Open Connections")
                    .key(format!("remote-status-manage-{}", host.id)),
            ),
        ),
        (HostAvailability::Blocked, _) => (
            format!("{label} · Needs re-pairing"),
            format!("{label} no longer accepts this device’s saved pairing."),
            RecoveryStep::new(RecoveryAction::SignIn)
                .label(format!("Open Connections to re-pair {label}"))
                .key(format!("remote-status-manage-{}", host.id)),
            None,
        ),
        _ => return None,
    };
    let preserved = if has_transcript {
        format!("Showing the last-known transcript. It updates when {label} is back.")
    } else {
        format!("This chat is kept on {label}. Its messages load here when {label} is back.")
    };
    let mut notice = RecoveryNotice::new(
        format!("remote-host-status-{}", host.id),
        title,
        cause.unwrap_or(fallback),
        preserved,
        primary,
    )
    .preserved_key("remote-chat-stale");
    if host.availability == HostAvailability::Blocked {
        notice = notice.blocked();
    }
    notice.more.extend(more);
    Some(notice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(availability: HostAvailability, blocked_reason: Option<PeerBlockedReason>) -> SidebarHost {
        SidebarHost { id: "host-b".into(), label: "Studio".into(), availability, blocked_reason }
    }

    #[test]
    fn a_reachable_computer_has_no_notice() {
        for availability in [HostAvailability::Online, HostAvailability::Connecting] {
            assert_eq!(host_recovery_notice(&host(availability, None), None, true, false), None);
        }
    }

    #[test]
    fn each_fault_offers_the_step_that_can_fix_it() {
        let step = |availability, reason| {
            let notice = host_recovery_notice(&host(availability, reason), None, true, false).expect("a notice");
            (notice.title, notice.primary.action)
        };
        assert_eq!(step(HostAvailability::Offline, None), ("Studio · Offline".to_owned(), RecoveryAction::Reconnect));
        for reason in [None, Some(PeerBlockedReason::Auth), Some(PeerBlockedReason::IdentityChanged)] {
            assert_eq!(
                step(HostAvailability::Blocked, reason),
                ("Studio · Needs re-pairing".to_owned(), RecoveryAction::SignIn)
            );
        }
        assert_eq!(
            step(HostAvailability::Blocked, Some(PeerBlockedReason::Protocol)),
            ("Studio · Update needed".to_owned(), RecoveryAction::Reconnect)
        );
    }

    #[test]
    fn it_claims_a_transcript_only_when_there_is_one() {
        let offline = host(HostAvailability::Offline, None);
        let kept = |has| host_recovery_notice(&offline, None, has, false).expect("a notice").preserved;
        assert_eq!(kept(true), "Showing the last-known transcript. It updates when Studio is back.");
        assert!(!kept(false).contains("last-known transcript"));
        assert!(kept(false).contains("kept on Studio"));
    }

    #[test]
    fn the_connections_own_cause_wins_and_a_running_reconnect_is_inert() {
        let offline = host(HostAvailability::Offline, None);
        let notice = host_recovery_notice(&offline, Some("Refused.".to_owned()), true, true).expect("a notice");
        assert_eq!(notice.cause, "Refused.");
        assert!(notice.primary.disabled);
    }
}

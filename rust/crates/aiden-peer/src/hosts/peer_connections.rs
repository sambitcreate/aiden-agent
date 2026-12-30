//! 1:1 Rust port of `renderer/lib/peer-connections.ts`.

use std::collections::HashSet;

use super::freeze_notice::peer_host_freeze_notice;
use crate::routes::PeerRouteKind;
use crate::types::{
    PeerBlockedReason, PeerConnectionFailure, PeerConnectionState, PeerDiscoveredDevice, PeerFeedState, PeerHostStatus,
    PeerHostView, PeerPairingFailure, PeerSupervisorState,
};

/// Soft status fills from the shared `Badge`; `Gray` is the neutral control fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PeerConnectionTone {
    Gray,
    Blue,
    Green,
    Warning,
    Red,
}

impl PeerConnectionTone {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gray => "gray",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Warning => "warning",
            Self::Red => "red",
        }
    }
}

/// `PeerHostPresentation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerHostPresentation {
    pub label: String,
    pub tone: PeerConnectionTone,
    pub detail: Option<String>,
    pub can_reconnect: bool,
    pub needs_repair: bool,
}

pub(super) fn seconds_text(ms: i64) -> String {
    let value = ((ms as f64) / 1_000.0).ceil() as i64;
    let clamped = value.max(1);
    if clamped == 1 { "1 second".to_owned() } else { format!("{clamped} seconds") }
}

/// `peerConnectionRecovery`.
pub fn peer_connection_recovery(host: &PeerHostView, failure: Option<PeerConnectionFailure>) -> String {
    let mut route_kinds: HashSet<PeerRouteKind> = HashSet::new();
    if let Some(routes) = &host.routes {
        for r in routes {
            route_kinds.insert(r.kind);
        }
    }
    if let Some(active) = host.active_route_kind {
        route_kinds.insert(active);
    }
    let only_route_kind = if route_kinds.len() == 1 { route_kinds.iter().next().copied() } else { None };
    let route_help = match only_route_kind {
        Some(PeerRouteKind::Tailscale) => {
            "On both computers, open Tailscale and check that they are online in the same tailnet. Check its access rules allow Aiden."
        }
        Some(PeerRouteKind::Lan) => {
            "Connect both computers to the same network. Check the other computer's firewall and Local Network permission for Aiden."
        }
        None => "Check that both computers are awake and connected to the same network or Tailscale.",
    };
    match failure {
        Some(PeerConnectionFailure::Dns) => {
            format!("Aiden couldn't resolve the other computer's address. {route_help}")
        }
        Some(PeerConnectionFailure::Refused) => {
            "The other computer refused the connection. Open Aiden there and turn on Control this device in Settings → Connections → Control this device. Check its firewall allows Aiden.".to_owned()
        }
        Some(PeerConnectionFailure::Timeout) => {
            format!("The other computer didn't respond in time. {route_help}")
        }
        Some(PeerConnectionFailure::Network) => {
            format!("There's no network route to the other computer. {route_help}")
        }
        Some(PeerConnectionFailure::Tls) => {
            "The secure connection failed. Check the date and time on both computers, update Aiden, then reconnect."
                .to_owned()
        }
        Some(PeerConnectionFailure::InvalidResponse) => {
            "The other computer returned an unreadable response. Update Aiden on both computers, then reconnect."
                .to_owned()
        }
        None | Some(PeerConnectionFailure::Unreachable) => format!("Couldn't reach that computer. {route_help}"),
    }
}

/// `peerHostPresentation`.
pub fn peer_host_presentation(
    host: &PeerHostView,
    status: Option<&PeerHostStatus>,
    now_ms: i64,
) -> PeerHostPresentation {
    let idle = |label: &str, tone: PeerConnectionTone| PeerHostPresentation {
        label: label.to_owned(),
        tone,
        detail: None,
        can_reconnect: false,
        needs_repair: false,
    };
    if !host.enabled {
        return idle("Off", PeerConnectionTone::Gray);
    }
    if let Some(status) = status {
        match &status.state {
            PeerSupervisorState::Disabled => return idle("Off", PeerConnectionTone::Gray),
            PeerSupervisorState::Connecting { .. } => return idle("Connecting", PeerConnectionTone::Blue),
            PeerSupervisorState::Connected { .. } => {
                if status.feed == PeerFeedState::Unsupported {
                    return PeerHostPresentation {
                        label: "Access unavailable".to_owned(),
                        tone: PeerConnectionTone::Warning,
                        detail: Some(
                            "Connected, but chat synchronization isn't available. Check access and app versions on the other computer.".to_owned(),
                        ),
                        can_reconnect: false,
                        needs_repair: false,
                    };
                }
                if status.feed != PeerFeedState::Live || status.stale {
                    return idle("Syncing chats", PeerConnectionTone::Blue);
                }
                return PeerHostPresentation {
                    detail: peer_host_freeze_notice(host, status.last_event_loop_stall.as_ref(), now_ms)
                        .map(|notice| notice.description),
                    ..idle("Ready", PeerConnectionTone::Green)
                };
            }
            PeerSupervisorState::Backoff { retry_at, .. } => {
                let freeze = (status.failure == Some(PeerConnectionFailure::Timeout))
                    .then(|| peer_host_freeze_notice(host, status.last_event_loop_stall.as_ref(), now_ms))
                    .flatten();
                return PeerHostPresentation {
                    label: "Reconnecting".to_owned(),
                    tone: PeerConnectionTone::Warning,
                    detail: Some(format!(
                        "{} Trying again in {}.",
                        freeze.map_or_else(
                            || peer_connection_recovery(host, status.failure),
                            |notice| notice.description
                        ),
                        seconds_text(retry_at - now_ms)
                    )),
                    can_reconnect: true,
                    needs_repair: false,
                };
            }
            PeerSupervisorState::Blocked { reason } => match reason {
                PeerBlockedReason::Auth => {
                    return PeerHostPresentation {
                        label: "Re-pair needed".to_owned(),
                        tone: PeerConnectionTone::Red,
                        detail: Some(
                            "Its access for this device was removed. Pair again to keep controlling it.".to_owned(),
                        ),
                        can_reconnect: false,
                        needs_repair: true,
                    };
                }
                PeerBlockedReason::IdentityChanged => {
                    return PeerHostPresentation {
                        label: "Identity changed".to_owned(),
                        tone: PeerConnectionTone::Red,
                        detail: Some(
                            "It no longer proves the identity saved when you paired. Re-pair only if you expected this.".to_owned(),
                        ),
                        can_reconnect: false,
                        needs_repair: true,
                    };
                }
                PeerBlockedReason::Protocol => {
                    return PeerHostPresentation {
                        label: "Update needed".to_owned(),
                        tone: PeerConnectionTone::Warning,
                        detail: Some(
                            "The two devices run incompatible versions of Aiden. Update both, then reconnect."
                                .to_owned(),
                        ),
                        can_reconnect: true,
                        needs_repair: false,
                    };
                }
            },
        }
    }
    match host.state {
        PeerConnectionState::Connected => idle("Connected", PeerConnectionTone::Green),
        PeerConnectionState::Connecting => idle("Connecting", PeerConnectionTone::Blue),
        PeerConnectionState::Unavailable => PeerHostPresentation {
            label: "Unavailable".to_owned(),
            tone: PeerConnectionTone::Warning,
            detail: None,
            can_reconnect: true,
            needs_repair: false,
        },
        PeerConnectionState::Disabled => idle("Off", PeerConnectionTone::Gray),
        PeerConnectionState::Disconnected => PeerHostPresentation {
            label: "Not connected".to_owned(),
            tone: PeerConnectionTone::Gray,
            detail: None,
            can_reconnect: true,
            needs_repair: false,
        },
    }
}

/// `mergePeerHostStatus`.
pub fn merge_peer_host_status(current: Option<&[PeerHostStatus]>, incoming: PeerHostStatus) -> Vec<PeerHostStatus> {
    let mut list: Vec<PeerHostStatus> = current.map(|s| s.to_vec()).unwrap_or_default();
    if let Some(pos) = list.iter().position(|s| s.host_id == incoming.host_id) {
        if list[pos].generation > incoming.generation {
            return list;
        }
        list[pos] = incoming;
    } else {
        list.push(incoming);
    }
    list
}

/// `PeerPairingOutcomeCopy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerPairingOutcomeCopy {
    pub title: String,
    pub message: String,
}

fn wait_text(seconds_left: u64) -> String {
    if seconds_left < 60 {
        if seconds_left == 1 { "1 second".to_owned() } else { format!("{seconds_left} seconds") }
    } else {
        let minutes = seconds_left.div_ceil(60);
        if minutes == 1 { "1 minute".to_owned() } else { format!("{minutes} minutes") }
    }
}

/// `peerPairingOutcomeCopy`.
pub fn peer_pairing_outcome_copy(outcome: &PeerPairingFailure) -> Option<PeerPairingOutcomeCopy> {
    match outcome {
        PeerPairingFailure::Cancelled => None,
        PeerPairingFailure::Denied => Some(PeerPairingOutcomeCopy {
            title: "Request declined".to_owned(),
            message: "The other device declined this request.".to_owned(),
        }),
        PeerPairingFailure::Expired => Some(PeerPairingOutcomeCopy {
            title: "Request expired".to_owned(),
            message: "Nobody answered in time. Send a new request when someone is at the other device.".to_owned(),
        }),
        PeerPairingFailure::RateLimited { retry_after_seconds } => Some(PeerPairingOutcomeCopy {
            title: "Too many attempts".to_owned(),
            message: match retry_after_seconds {
                Some(sec) if *sec > 0 => {
                    format!("The other device is pausing new requests. Try again in {}.", wait_text(*sec))
                }
                _ => "The other device is pausing new requests. Wait a moment and try again.".to_owned(),
            },
        }),
        PeerPairingFailure::Closed => Some(PeerPairingOutcomeCopy {
            title: "Requests are off".to_owned(),
            message:
                "Turn on Accept connection requests in Settings → Connections → Control this device on the other device, or use a setup code."
                    .to_owned(),
        }),
        PeerPairingFailure::Unsupported => Some(PeerPairingOutcomeCopy {
            title: "Update the other device".to_owned(),
            message: "It runs an older Aiden without connection requests. Update it, or use a setup code.".to_owned(),
        }),
        PeerPairingFailure::InvalidCode => Some(PeerPairingOutcomeCopy {
            title: "Code not accepted".to_owned(),
            message: "Check the setup code and address shown on the other device, then try again.".to_owned(),
        }),
        PeerPairingFailure::Failed { message } => {
            Some(PeerPairingOutcomeCopy { title: "Couldn't pair".to_owned(), message: message.clone() })
        }
    }
}

/// `PeerDiscoveredRow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerDiscoveredRow {
    pub device: PeerDiscoveredDevice,
    pub connect: bool,
    pub setup_code: bool,
    pub note: String,
}

/// `peerDiscoveredRows`.
pub fn peer_discovered_rows(devices: &[PeerDiscoveredDevice], replace_host_id: Option<&str>) -> Vec<PeerDiscoveredRow> {
    devices
        .iter()
        .filter(|d| replace_host_id.is_none_or(|id| d.id == id))
        .map(|device| {
            let route = if device.route == PeerRouteKind::Tailscale { "Tailscale" } else { "Same network" };
            if device.paired && Some(device.id.as_str()) != replace_host_id {
                return PeerDiscoveredRow {
                    device: device.clone(),
                    connect: false,
                    setup_code: false,
                    note: format!("{route} · Already paired"),
                };
            }
            PeerDiscoveredRow {
                device: device.clone(),
                connect: device.pairing_requests,
                setup_code: true,
                note: if device.pairing_requests {
                    route.to_owned()
                } else {
                    format!("{route} · Requests off, use a setup code")
                },
            }
        })
        .collect()
}

/// `peerLocalNameError`.
pub fn peer_local_name_error(value: &str) -> Option<&'static str> {
    let mut collapsed = String::new();
    let mut in_ws = false;
    for ch in value.chars() {
        if ch.is_whitespace() && !ch.is_control() || matches!(ch, ' ' | '\t' | '\n' | '\r') {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            collapsed.push(ch);
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return Some("Enter a name.");
    }
    if trimmed.chars().count() > 80 {
        return Some("Use up to 80 characters.");
    }
    if trimmed.chars().any(char::is_control) {
        return Some("Remove control characters.");
    }
    None
}

/// `mintPeerPairingAttemptId`.
pub fn mint_peer_pairing_attempt_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

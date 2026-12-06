//! Remote pairing lifecycle & connection status helpers, ported verbatim from
//! `renderer/lib/remote-pairing-lifecycle.ts` and `renderer/lib/remote-connection-status.ts`.

/// Device last-seen writes are intentionally throttled to five minutes in the main process.
/// A ten-minute window avoids flipping an actively used phone to inactive between those
/// bounded writes.
pub const REMOTE_DEVICE_ACTIVE_WINDOW_MS: i64 = 10 * 60_000;

/// Connection mode for Remote Access (`AidenRemoteConnectionMode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RemoteConnectionMode {
    #[default]
    Lan,
    Tailscale,
    Both,
}

impl RemoteConnectionMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
            Self::Both => "both",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "lan" => Some(Self::Lan),
            "tailscale" => Some(Self::Tailscale),
            "both" => Some(Self::Both),
            _ => None,
        }
    }
}

/// Transport selected for a pairing session (`"lan" | "tailscale"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemotePairingTransport {
    Lan,
    Tailscale,
}

impl RemotePairingTransport {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
        }
    }
}

/// A paired device (`AidenRemoteDeviceView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDeviceView {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub client_version: String,
    pub capabilities: Vec<String>,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub revoked_at: Option<i64>,
}

/// Main-owned pairing status (`AidenRemotePairingStatusView["state"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemotePairingStatusState {
    AwaitingScan,
    Finishing,
    Failed,
    Expired,
}

/// Main-owned pairing status (`AidenRemotePairingStatusView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePairingStatusView {
    pub session_id: String,
    pub state: RemotePairingStatusState,
    pub device_id: Option<String>,
}

/// Evaluated lifecycle of an open pairing dialog (`RemotePairingLifecycle`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemotePairingLifecycle {
    Unrelated,
    AwaitingScan,
    Finishing { device: Option<RemoteDeviceView> },
    Connected { device: RemoteDeviceView },
    Cancelled { device: RemoteDeviceView },
    Failed,
    Expired,
}

/// Badge tone in `remotePairingPresentation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingBadgeTone {
    Blue,
    Red,
}

/// Presentation of the pairing dialog (`remotePairingPresentation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePairingPresentation {
    pub badge: String,
    pub tone: PairingBadgeTone,
    pub qr_disabled: bool,
}

/// `evaluateRemotePairingLifecycle`.
pub fn evaluate_remote_pairing_lifecycle(
    pairing_session_id: &str,
    status: Option<&RemotePairingStatusView>,
    devices: &[RemoteDeviceView],
) -> RemotePairingLifecycle {
    let Some(status) = status else {
        return RemotePairingLifecycle::Unrelated;
    };
    if status.session_id != pairing_session_id {
        return RemotePairingLifecycle::Unrelated;
    }
    match status.state {
        RemotePairingStatusState::Failed => return RemotePairingLifecycle::Failed,
        RemotePairingStatusState::Expired => return RemotePairingLifecycle::Expired,
        RemotePairingStatusState::AwaitingScan => return RemotePairingLifecycle::AwaitingScan,
        RemotePairingStatusState::Finishing => {}
    }
    let device = status.device_id.as_deref().and_then(|id| devices.iter().find(|d| d.id == id)).cloned();
    if let Some(ref dev) = device
        && dev.revoked_at.is_some()
    {
        return RemotePairingLifecycle::Cancelled { device: dev.clone() };
    }
    match device {
        None => RemotePairingLifecycle::Finishing { device: None },
        Some(dev) if dev.last_seen_at == 0 => RemotePairingLifecycle::Finishing { device: Some(dev) },
        Some(dev) => RemotePairingLifecycle::Connected { device: dev },
    }
}

/// `effectiveRemotePairingLifecycle`.
pub fn effective_remote_pairing_lifecycle(
    lifecycle: RemotePairingLifecycle,
    seconds_remaining: i64,
) -> RemotePairingLifecycle {
    if matches!(lifecycle, RemotePairingLifecycle::AwaitingScan) && seconds_remaining <= 0 {
        return RemotePairingLifecycle::Expired;
    }
    lifecycle
}

/// `remotePairingPresentation`.
pub fn remote_pairing_presentation(
    lifecycle: &RemotePairingLifecycle,
    seconds_remaining: i64,
) -> RemotePairingPresentation {
    match lifecycle {
        RemotePairingLifecycle::Finishing { .. } => RemotePairingPresentation {
            badge: "Finishing connection".to_owned(),
            tone: PairingBadgeTone::Blue,
            qr_disabled: true,
        },
        RemotePairingLifecycle::Failed => RemotePairingPresentation {
            badge: "Pairing failed".to_owned(),
            tone: PairingBadgeTone::Red,
            qr_disabled: true,
        },
        RemotePairingLifecycle::Expired => {
            RemotePairingPresentation { badge: "Expired".to_owned(), tone: PairingBadgeTone::Red, qr_disabled: true }
        }
        RemotePairingLifecycle::Cancelled { .. } => RemotePairingPresentation {
            badge: "Pairing cancelled".to_owned(),
            tone: PairingBadgeTone::Red,
            qr_disabled: true,
        },
        RemotePairingLifecycle::Unrelated
        | RemotePairingLifecycle::AwaitingScan
        | RemotePairingLifecycle::Connected { .. } => {
            if seconds_remaining > 0 {
                let mins = seconds_remaining / 60;
                let secs = seconds_remaining % 60;
                RemotePairingPresentation {
                    badge: format!("Expires in {mins}:{secs:02}"),
                    tone: PairingBadgeTone::Blue,
                    qr_disabled: false,
                }
            } else {
                RemotePairingPresentation {
                    badge: "Expired".to_owned(),
                    tone: PairingBadgeTone::Red,
                    qr_disabled: true,
                }
            }
        }
    }
}

/// Grouped devices (`RemoteDeviceGroups`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteDeviceGroups {
    pub active: Vec<RemoteDeviceView>,
    pub pending: Vec<RemoteDeviceView>,
    pub inactive: Vec<RemoteDeviceView>,
    pub previous: Vec<RemoteDeviceView>,
}

fn newest_first(left: &RemoteDeviceView, right: &RemoteDeviceView) -> std::cmp::Ordering {
    let left_ts = left.revoked_at.unwrap_or(left.last_seen_at);
    let right_ts = right.revoked_at.unwrap_or(right.last_seen_at);
    right_ts.cmp(&left_ts)
}

/// `groupRemoteDevices`.
pub fn group_remote_devices(devices: &[RemoteDeviceView], now_ms: i64, service_running: bool) -> RemoteDeviceGroups {
    let mut groups = RemoteDeviceGroups::default();
    for device in devices {
        if device.revoked_at.is_some() {
            groups.previous.push(device.clone());
            continue;
        }
        if device.last_seen_at == 0 {
            groups.pending.push(device.clone());
            continue;
        }
        let seen_recently = device.last_seen_at >= now_ms - REMOTE_DEVICE_ACTIVE_WINDOW_MS;
        if service_running && seen_recently {
            groups.active.push(device.clone());
        } else {
            groups.inactive.push(device.clone());
        }
    }
    groups.active.sort_by(newest_first);
    groups.pending.sort_by_key(|l| std::cmp::Reverse(l.created_at));
    groups.inactive.sort_by(newest_first);
    groups.previous.sort_by(newest_first);
    groups
}

/// `remoteConnectionSummary`.
pub fn remote_connection_summary(
    enabled: bool,
    running: bool,
    error: Option<&str>,
    active_device_count: usize,
) -> String {
    if !enabled {
        return "Off".to_owned();
    }
    if error.is_some_and(|e| !e.is_empty()) || !running {
        return "Needs attention".to_owned();
    }
    if active_device_count == 0 {
        return "Ready for a device".to_owned();
    }
    format!("{active_device_count} recently active")
}

/// `remoteDeviceTypeLabel`.
pub fn remote_device_type_label(device_type: &str) -> &'static str {
    match device_type {
        "mac" => "Mac",
        "linux" => "Linux",
        "android" => "Android device",
        "ipad" => "iPad",
        "iphone" => "iPhone",
        _ => "Device",
    }
}

/// `localComputerNoun`: `"Mac"` on macOS, `"computer"` everywhere else.
pub const fn local_computer_noun(platform: aiden_core::Platform) -> &'static str {
    match platform {
        aiden_core::Platform::MacOs => "Mac",
        aiden_core::Platform::Linux | aiden_core::Platform::Other => "computer",
    }
}

/// `thisComputerLabel`: `"This Mac"` or `"This computer"`.
pub fn this_computer_label(platform: aiden_core::Platform) -> String {
    format!("This {}", local_computer_noun(platform))
}

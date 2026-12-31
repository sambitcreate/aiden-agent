//! Settings → Connections → Remote Access (`remote-access-settings.tsx`), pairing lifecycle
//! (`remote-pairing-lifecycle.ts`), polling cadence (`queries.ts`), and the pairing request
//! approval sheet (`remote-pairing-request-sheet.tsx`, `remote-connection-requests-field.tsx`).

mod dialogs;
pub mod lifecycle;
mod live_poll;
pub mod peer_hosts;
pub mod polling;
pub mod request_sheet;
pub mod setup_review;
pub mod view;
pub mod work;

use std::sync::Arc;

use aiden_ui::components::overlay::DialogState;
use aiden_ui::components::settings::DisclosureOpenState;
use rune::TextEdit;

pub use dialogs::overlays;
pub use lifecycle::{
    PairingBadgeTone, REMOTE_DEVICE_ACTIVE_WINDOW_MS, RemoteConnectionMode, RemoteDeviceGroups, RemoteDeviceView,
    RemotePairingLifecycle, RemotePairingPresentation, RemotePairingStatusState, RemotePairingStatusView,
    RemotePairingTransport, effective_remote_pairing_lifecycle, evaluate_remote_pairing_lifecycle,
    group_remote_devices, local_computer_noun, remote_connection_summary, remote_device_type_label,
    remote_pairing_presentation, this_computer_label,
};
pub use live_poll::tick_live_poll;
pub use peer_hosts::{
    PEER_ADD_DEVICE_BTN_KEY, PEER_ADD_SHEET_KEY, PEER_HOSTS_PAGE_KEY, PEER_LINK_INPUT_KEY, PEER_RENAME_INPUT_KEY,
    PEER_SETUP_ADDRESS_KEY, PEER_SETUP_CODE_KEY, PeerAddDeviceStep, PeerAddRetryTarget, PeerHostsUi, PickedPeerDevice,
    body as peer_hosts_body, overlays as peer_hosts_overlays, page as peer_hosts_page,
};
pub use polling::{
    AIDEN_REMOTE_IDLE_POLL_MS, AIDEN_REMOTE_LIVE_POLL_MS, RemoteSettingsPollOptions, RemoteSettingsPoller,
    WindowActivity,
};
pub use request_sheet::{
    NextPairingRequest, PAIRING_ALLOW_ARM_MS, RemotePairingRequestPrompt, accept_connection_requests_field,
    format_countdown, format_pairing_match_code, next_pairing_request, pairing_request_overlay,
    pairing_request_seconds_left, pairing_request_sheet_body, parse_iso_timestamp_ms, sync_pairing_request_sheet,
};
pub use view::{body, close_open_pairing, page, sync_remote_snapshot};
pub use work::{PairingClose, RemoteAnswer, RemoteWork};

/// Approved folder root (`AidenRemoteApprovedRootView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteApprovedRootView {
    pub id: String,
    pub label: String,
    pub folder_path: String,
    pub created_at: i64,
}

/// Remote Access status (`AidenRemoteStatusView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteStatusView {
    pub enabled: bool,
    pub running: bool,
    pub connection_mode: RemoteConnectionMode,
    pub lan_port: u32,
    pub lan_endpoint: Option<String>,
    pub tailscale_endpoint: Option<String>,
    pub tailscale_route_preview: Option<String>,
    pub tailscale_connected: bool,
    pub tailscale_installed: bool,
    pub tailscale_route_state: String,
    pub tailscale_error_code: Option<String>,
    pub paired_device_count: usize,
    pub approved_root_count: usize,
    pub accept_pairing_requests: Option<bool>,
    pub error_code: Option<String>,
    pub error: Option<String>,
}

impl Default for RemoteStatusView {
    fn default() -> Self {
        Self {
            enabled: false,
            running: false,
            connection_mode: RemoteConnectionMode::Lan,
            lan_port: 49_220,
            lan_endpoint: None,
            tailscale_endpoint: None,
            tailscale_route_preview: None,
            tailscale_connected: false,
            tailscale_installed: false,
            tailscale_route_state: "unavailable".to_owned(),
            tailscale_error_code: None,
            paired_device_count: 0,
            approved_root_count: 0,
            accept_pairing_requests: None,
            error_code: None,
            error: None,
        }
    }
}

/// Complete settings snapshot (`AidenRemoteSettingsSnapshot`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteSettingsSnapshot {
    pub instance_id: String,
    pub display_name: String,
    pub status: RemoteStatusView,
    pub devices: Vec<RemoteDeviceView>,
    pub approved_roots: Vec<RemoteApprovedRootView>,
    pub pairing: Option<RemotePairingStatusView>,
}

/// Pairing bootstrap returned by `remote:beginPairing` / `remote:setupPairing`
/// (`AidenRemotePairingBootstrapView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePairingBootstrapView {
    pub pairing_session_id: String,
    pub protocol_version: u32,
    pub instance_id: String,
    pub endpoint: String,
    pub server_spki_sha256: String,
    pub secret: String,
    pub expires_at: String,
    pub qr_payload: String,
    pub manual_code: String,
}

/// Result of `remote:beginPairing` / `remote:setupPairing` (`AidenRemoteBeginPairingResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteBeginPairingResult {
    Bootstrap(RemotePairingBootstrapView),
    TlsEndpointFailure { code: String, message: String },
}

/// Review payload sent with `remote:setupPairing`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSetupReview {
    pub transport: RemotePairingTransport,
    pub instance_id: String,
    pub enabled: bool,
    pub connection_mode: RemoteConnectionMode,
}

/// Takeover review token (`AidenRemoteTailscaleTakeoverReviewView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTakeoverReview {
    pub token: String,
    pub expires_at: i64,
}

/// Renders a QR payload string into an RGBA [`rune::Image`] of at most 512×512 pixels (TS
/// `QRCode.toDataURL(..., { width: 512, margin: 2, errorCorrectionLevel: "M" })`, dark
/// `#000000`, light `#ffffff`), shown in a 256-point box. The secret only ever enters the pixel
/// buffer.
pub fn render_pairing_qr(payload: &str) -> Option<rune::Image> {
    let code = qrcode::QrCode::with_error_correction_level(payload.as_bytes(), qrcode::EcLevel::M).ok()?;
    let modules = code.width();
    let margin = 2usize;
    let total = modules + margin * 2;
    let scale = (512usize / total).max(1);
    let size = total * scale;
    let mut rgba = vec![255u8; size * size * 4];
    for my in 0..modules {
        for mx in 0..modules {
            if matches!(code[(mx, my)], qrcode::Color::Dark) {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let px = (mx + margin) * scale + dx;
                        let py = (my + margin) * scale + dy;
                        let idx = (py * size + px) * 4;
                        rgba[idx] = 0;
                        rgba[idx + 1] = 0;
                        rgba[idx + 2] = 0;
                        rgba[idx + 3] = 255;
                    }
                }
            }
        }
    }
    let cache = rune::ImageCache::new(Arc::new(|| {}));
    Some(cache.rgba(size as u32, size as u32, rgba))
}

/// Transient UI state for Settings → Remote Access, stored in [`crate::SettingsUi`].
#[derive(Debug, Clone)]
pub struct RemoteAccessUi {
    pub setup_transport: Option<RemotePairingTransport>,
    pub setup_review: Option<RemoteSetupReview>,
    pub setup_review_dialog: DialogState,
    pub setup_error: Option<String>,
    /// What is under way ([`RemoteWork`]); the page starts nothing else meanwhile.
    pub busy: Option<String>,
    /// A folder that was chosen while the page was busy; it is approved next.
    pub chosen_root: Option<std::path::PathBuf>,
    /// The page was left while its pairing code was made.
    pub pairing_left: bool,
    pub pairing: Option<RemotePairingBootstrapView>,
    pub pairing_dialog: DialogState,
    pub pairing_qr: Option<rune::Image>,
    pub observed_pairing_session: Option<String>,
    pub completed_pairing_device_id: Option<String>,
    /// The device that just connected: its row takes focus and is highlighted for three seconds.
    pub highlighted_device_id: Option<String>,
    /// When the highlight ends (epoch ms); unset until the row has been shown.
    pub highlight_until_ms: Option<u64>,
    pub revoke_device: Option<RemoteDeviceView>,
    pub revoke_dialog: DialogState,
    pub remove_root_id: Option<String>,
    pub remove_root_dialog: DialogState,
    pub takeover_review: Option<RemoteTakeoverReview>,
    pub takeover_dialog: DialogState,
    pub move_port_review: bool,
    pub move_port_dialog: DialogState,
    pub display_name_draft: TextEdit,
    pub display_name_focused: bool,
    pub display_name_synced_from: Option<String>,
    pub computer_disclosure_open: bool,
    pub connection_disclosure: DisclosureOpenState,
    pub workspace_disclosure_open: bool,
    pub previous_devices_open: bool,
    pub folder_review_open: bool,
    pub connection_mode_menu_open: bool,
    /// The highlighted row of the open connection-method or Add device menu.
    pub menu_highlight: Option<usize>,
    pub add_device_menu_open: bool,
    pub poller: RemoteSettingsPoller,
    /// Whether the open Settings → Remote Access page holds a live poll observer.
    pub live_poll_mounted: bool,
    /// The app-wide connection-request approval sheet (`PairingRequestSheet`).
    pub pairing_request_dialog: DialogState,
    /// Requests the person already answered this session.
    pub pairing_request_answered: Vec<String>,
    /// The answer still being applied.
    pub pairing_request_pending: Option<String>,
    /// That answer is Allow.
    pub pairing_request_allowing: bool,
    /// When each shown request first appeared (Allow arms after one second).
    pub pairing_request_seen: Vec<(String, i64)>,
    /// Requests whose Allow is live.
    pub pairing_request_armed: Vec<String>,
    /// The request id currently focused in the pairing-request sheet (so a replacement resets focus to Deny).
    pub pairing_request_active_id: Option<String>,
    /// Settings → Connections → Control other devices UI state.
    pub peers: PeerHostsUi,
}

impl Default for RemoteAccessUi {
    fn default() -> Self {
        Self {
            setup_transport: None,
            setup_review: None,
            setup_review_dialog: DialogState::default(),
            setup_error: None,
            busy: None,
            chosen_root: None,
            pairing_left: false,
            pairing: None,
            pairing_dialog: DialogState::default(),
            pairing_qr: None,
            observed_pairing_session: None,
            completed_pairing_device_id: None,
            highlighted_device_id: None,
            highlight_until_ms: None,
            revoke_device: None,
            revoke_dialog: DialogState::default(),
            remove_root_id: None,
            remove_root_dialog: DialogState::default(),
            takeover_review: None,
            takeover_dialog: DialogState::default(),
            move_port_review: false,
            move_port_dialog: DialogState::default(),
            display_name_draft: TextEdit::new(""),
            display_name_focused: false,
            display_name_synced_from: None,
            computer_disclosure_open: false,
            connection_disclosure: DisclosureOpenState::default(),
            workspace_disclosure_open: false,
            previous_devices_open: false,
            folder_review_open: false,
            connection_mode_menu_open: false,
            menu_highlight: None,
            add_device_menu_open: false,
            poller: RemoteSettingsPoller::new(),
            live_poll_mounted: false,
            pairing_request_dialog: DialogState::default(),
            pairing_request_answered: Vec::new(),
            pairing_request_pending: None,
            pairing_request_allowing: false,
            pairing_request_seen: Vec::new(),
            pairing_request_armed: Vec::new(),
            pairing_request_active_id: None,
            peers: PeerHostsUi::default(),
        }
    }
}

/// The computer name's form: Save, or Return in its field, saves a name that changed.
fn save_display_name<H: crate::SettingsHost>(host: &mut H, _tx: &mut rune::Tx) {
    let ui = &host.settings_ui().remote;
    let name = ui.display_name_draft.text.clone();
    let current = host.remote_access_snapshot().and_then(Result::ok).map(|snapshot| snapshot.display_name);
    if ui.busy.is_some() || name.trim().is_empty() || current.as_deref() == Some(name.trim()) {
        return;
    }
    work::start(host, RemoteWork::SetDisplayName(name));
}

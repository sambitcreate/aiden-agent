//! What Remote Access is asked to do from the window. Each of these can take seconds (listeners
//! drain, Tailscale's command line answers), so the host does it away from the window and hands
//! the answer to [`finish`]; the page draws what is under way meanwhile (`mutate`, `beginPairing`
//! and `closePairing` in `renderer/components/settings/remote-access-settings.tsx`).

use std::path::PathBuf;

use aiden_ui::components::overlay::DialogState;
use rune::Icon;

use super::view::friendly_tailscale_error;
use super::{
    RemoteBeginPairingResult, RemoteConnectionMode, RemoteDeviceView, RemotePairingTransport, RemoteSetupReview,
    RemoteTakeoverReview, local_computer_noun, render_pairing_qr, setup_review, sync_remote_snapshot,
};
use crate::SettingsHost;

/// One thing asked of Remote Access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteWork {
    /// `remote:setEnabled`.
    SetEnabled(bool),
    /// `remote:setConnectionMode`.
    SetConnectionMode(RemoteConnectionMode),
    /// `remote:setAcceptPairingRequests`.
    SetAcceptRequests(bool),
    /// `remote:setDisplayName`.
    SetDisplayName(String),
    /// `remote:tailscaleConnect`.
    ConnectTailscale,
    /// `remote:tailscaleDisconnect`.
    DisconnectTailscale,
    /// `remote:tailscaleReconcile`.
    ReconcileTailscale,
    /// `remote:tailscaleReviewTakeover`.
    ReviewTakeover,
    /// `remote:tailscaleTakeOver`, with the reviewed token.
    TakeOver(String),
    /// `remote:moveToAvailablePort`.
    MovePort,
    /// `remote:addApprovedRoot`, with the folder chosen for it.
    AddRoot(PathBuf),
    /// `remote:removeApprovedRoot`.
    RemoveRoot(String),
    /// `remote:revokeDevice`.
    RevokeDevice(String),
    /// `remote:beginPairing`, or `remote:setupPairing` with what the person reviewed.
    Pair { transport: RemotePairingTransport, review: Option<RemoteSetupReview> },
    /// `remote:closePairing`.
    ClosePairing { session: String, reason: PairingClose },
    /// `remote:respondPairingRequest`.
    AnswerRequest { id: String, device: String, allow: bool },
}

/// Why a pairing window closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingClose {
    /// Its page is gone, or the device it paired was removed.
    Quietly,
    /// The person closed it.
    Dismissed,
    /// This device connected with it.
    Connected(Box<RemoteDeviceView>),
}

/// What came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteAnswer {
    Done,
    Pairing(RemoteBeginPairingResult),
    Takeover(RemoteTakeoverReview),
    /// The answered connection request: whether the device is let in, or its credential failed.
    Request {
        approved: bool,
        failed: bool,
    },
}

impl RemoteWork {
    /// `busy`: what the page shows as under way. One at a time.
    const fn operation(&self) -> Option<&'static str> {
        Some(match self {
            Self::SetEnabled(_) => "enabled",
            Self::SetConnectionMode(_) => "mode",
            Self::SetAcceptRequests(_) => "pairingRequests",
            Self::SetDisplayName(_) => "displayName",
            Self::ConnectTailscale | Self::DisconnectTailscale | Self::ReconcileTailscale => "tailscale",
            Self::ReviewTakeover => "tailscaleReview",
            Self::TakeOver(_) => "tailscaleTakeover",
            Self::MovePort => "movePort",
            Self::AddRoot(_) => "addRoot",
            Self::RemoveRoot(_) => "removeRoot",
            Self::RevokeDevice(_) => "revoke",
            Self::Pair { .. } => "pairing",
            Self::ClosePairing { reason: PairingClose::Dismissed | PairingClose::Connected(_), .. } => "closingPairing",
            Self::ClosePairing { reason: PairingClose::Quietly, .. } | Self::AnswerRequest { .. } => return None,
        })
    }

    /// Whether what went wrong is Tailscale's, which has its own words.
    const fn is_tailscale(&self) -> bool {
        matches!(
            self,
            Self::ConnectTailscale
                | Self::DisconnectTailscale
                | Self::ReconcileTailscale
                | Self::ReviewTakeover
                | Self::TakeOver(_)
        )
    }
}

/// Starts `work` unless the page is still busy with something else.
pub fn start(host: &mut dyn SettingsHost, work: RemoteWork) {
    if let Some(operation) = work.operation() {
        let ui = &mut host.settings_ui_mut().remote;
        if ui.busy.is_some() {
            // The system's folder picker can close long after it was opened: the choice waits.
            if let RemoteWork::AddRoot(folder) = work {
                ui.chosen_root = Some(folder);
            }
            return;
        }
        ui.busy = Some(operation.to_owned());
        if operation == "pairing" {
            ui.setup_error = None;
            ui.completed_pairing_device_id = None;
            ui.observed_pairing_session = None;
            ui.pairing_left = false;
        }
    }
    if let Err(error) = host.remote_start(work.clone()) {
        finish(host, work, Err(error));
    }
}

/// `work` has its answer: the page shows it, and what the host knows now.
pub fn finish(host: &mut dyn SettingsHost, work: RemoteWork, answer: Result<RemoteAnswer, String>) {
    if work.operation().is_some() {
        host.settings_ui_mut().remote.busy = None;
    }
    if let Err(error) = &answer
        && !matches!(work, RemoteWork::Pair { .. } | RemoteWork::ClosePairing { .. })
    {
        if work.is_tailscale() {
            let label = local_computer_noun(host.platform());
            host.toast_error(&friendly_tailscale_error(error, label), None);
        } else {
            host.toast_error(error, None);
        }
    }
    let ui = &mut host.settings_ui_mut().remote;
    match (work, answer) {
        (RemoteWork::Pair { review, .. }, answer) => land_pairing(host, review.is_some(), answer),
        (RemoteWork::ClosePairing { session, reason }, answer) => land_close(host, &session, reason, answer.is_ok()),
        (RemoteWork::AnswerRequest { id, device, allow }, answer) => {
            if !ui.pairing_request_answered.contains(&id) {
                ui.pairing_request_answered.push(id);
            }
            ui.pairing_request_pending = None;
            if allow && let Ok(RemoteAnswer::Request { approved, failed }) = answer {
                let label = local_computer_noun(host.platform());
                if failed {
                    host.toast_error(&format!("Aiden couldn't connect {device}. Ask it to try again."), None);
                } else if approved {
                    host.toast_success(&format!("{device} can now control this {label}."), None);
                } else {
                    host.toast(&format!("The request from {device} is no longer waiting."), None);
                }
            }
        }
        (RemoteWork::TakeOver(_), answer) => {
            ui.takeover_review = None;
            ui.takeover_dialog.open = false;
            if answer.is_ok() {
                host.toast_success("This Aiden profile now owns the mobile route.", None);
            }
        }
        (RemoteWork::RevokeDevice(_), _) => {
            ui.revoke_device = None;
            ui.revoke_dialog.open = false;
        }
        (RemoteWork::RemoveRoot(_), _) => {
            ui.remove_root_id = None;
            ui.remove_root_dialog.open = false;
        }
        (RemoteWork::MovePort, Ok(_)) => {
            ui.move_port_review = false;
            ui.move_port_dialog.open = false;
        }
        (_, Ok(RemoteAnswer::Takeover(review))) => {
            ui.takeover_review = Some(review);
            ui.takeover_dialog.open = true;
        }
        _ => {}
    }
    sync_remote_snapshot(host);
    let ui = &mut host.settings_ui_mut().remote;
    if ui.busy.is_none()
        && let Some(folder) = ui.chosen_root.take()
    {
        start(host, RemoteWork::AddRoot(folder));
    }
}

/// The code window opens, or the page says why it can't. A code that comes after its page was left
/// is not shown to anyone, so it stops working at once.
fn land_pairing(host: &mut dyn SettingsHost, reviewed: bool, answer: Result<RemoteAnswer, String>) {
    let left = std::mem::take(&mut host.settings_ui_mut().remote.pairing_left);
    let bootstrap = match answer {
        Ok(RemoteAnswer::Pairing(RemoteBeginPairingResult::Bootstrap(bootstrap))) => bootstrap,
        _ if left => return,
        Ok(RemoteAnswer::Pairing(RemoteBeginPairingResult::TlsEndpointFailure { message, .. })) => {
            host.toast_error(&message, None);
            return setup_review::refresh(host);
        }
        Ok(_) => return,
        Err(error) => {
            let message = friendly_tailscale_error(&error, local_computer_noun(host.platform()));
            host.settings_ui_mut().remote.setup_error = Some(message.clone());
            host.toast_error(&message, None);
            return setup_review::refresh(host);
        }
    };
    if left {
        let session = bootstrap.pairing_session_id;
        return start(host, RemoteWork::ClosePairing { session, reason: PairingClose::Quietly });
    }
    let qr = render_pairing_qr(&bootstrap.qr_payload);
    if qr.is_none() {
        host.toast_error("Aiden couldn't draw the pairing code.", None);
    }
    let ui = &mut host.settings_ui_mut().remote;
    ui.observed_pairing_session = Some(bootstrap.pairing_session_id.clone());
    ui.pairing_qr = qr;
    ui.pairing = Some(bootstrap);
    ui.pairing_dialog.open = true;
    if reviewed {
        setup_review::close(host);
    }
}

/// The code window closes once this computer stopped taking its code; until then it stays.
fn land_close(host: &mut dyn SettingsHost, session: &str, reason: PairingClose, closed: bool) {
    let ui = &mut host.settings_ui_mut().remote;
    let shown = ui.pairing.as_ref().is_some_and(|pairing| pairing.pairing_session_id == session);
    if closed && shown {
        (ui.pairing, ui.pairing_qr, ui.observed_pairing_session) = (None, None, None);
        ui.pairing_dialog.open = false;
    }
    match reason {
        PairingClose::Quietly => {}
        PairingClose::Dismissed if closed => {}
        PairingClose::Dismissed => host.toast_error("Aiden couldn't close this pairing window.", None),
        PairingClose::Connected(device) if closed => {
            if shown {
                (ui.highlighted_device_id, ui.highlight_until_ms) = (Some(device.id), None);
            }
            host.toast_success(&format!("{} connected.", device.name), None);
        }
        PairingClose::Connected(_) => {
            host.toast_error("The device connected, but Aiden couldn't close the pairing window.", None);
        }
    }
}

/// `state` while its dialog's own work is `busy`: it stays open and takes no other answer.
pub(super) fn while_busy(state: &DialogState, busy: bool) -> DialogState {
    let mut state = state.clone();
    state.busy = busy;
    state
}

/// A button's icon, or the spinner while its own work is under way.
pub(super) const fn working_icon(working: bool, idle: &'static Icon) -> &'static Icon {
    if working { &aiden_icons::lucide::LOADER_CIRCLE } else { idle }
}

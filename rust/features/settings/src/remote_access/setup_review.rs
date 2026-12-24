//! The guided setup review (`Connect your phone to this Mac?` in
//! `renderer/components/settings/remote-access-settings.tsx`): what turning phone access on does,
//! confirmed against the settings the person reviewed.

use aiden_theme::generated::RADII;
use aiden_ui::components::controls::radio_cards;
use aiden_ui::components::data::disclosure;
use aiden_ui::components::overlay::{DialogActions, DialogFrame, DialogLayer, DialogSize, dialog, dialog_footer};
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, text};

use super::view::{SETUP_REVIEW_DIALOG_KEY, begin_pairing, pairing_transport_choices};
use super::{
    RemoteConnectionMode, RemotePairingTransport, RemoteSettingsSnapshot, RemoteSetupReview, local_computer_noun,
};
use crate::{Look, SettingsHost};

/// The review's Connection method choice, when the saved connection allows both.
pub const REVIEW_TRANSPORT_RADIO_KEY: &str = "remote-review-transport";
/// The fold naming the folders phones may browse.
pub const FOLDER_REVIEW_KEY: &str = "remote-folder-review";

/// The review of connecting over `transport` as `snapshot` stands.
pub(super) fn review_of(snapshot: &RemoteSettingsSnapshot, transport: RemotePairingTransport) -> RemoteSetupReview {
    RemoteSetupReview {
        transport,
        instance_id: snapshot.instance_id.clone(),
        enabled: snapshot.status.enabled,
        connection_mode: snapshot.status.connection_mode,
    }
}

/// `openSetupReview`.
pub(super) fn open(host: &mut dyn SettingsHost, review: RemoteSetupReview) {
    let ui = &mut host.settings_ui_mut().remote;
    ui.setup_error = None;
    ui.setup_review = Some(review);
    ui.setup_review_dialog.open = true;
    ui.folder_review_open = false;
}

fn close(host: &mut dyn SettingsHost) {
    let ui = &mut host.settings_ui_mut().remote;
    if ui.busy.is_none() {
        ui.setup_review = None;
        ui.setup_review_dialog.open = false;
    }
}

/// `refreshSetupReview`: after a failed setup the open review is of the settings as they are now, so
/// the next confirm is not refused for the same drift. The method stays while the mode allows it.
fn refresh(host: &mut dyn SettingsHost) {
    let Some(Ok(snapshot)) = host.remote_access_snapshot() else { return };
    let Some(current) = host.settings_ui().remote.setup_review.as_ref().map(|review| review.transport) else { return };
    let transport = match (snapshot.status.connection_mode, current) {
        (RemoteConnectionMode::Lan, _) => RemotePairingTransport::Lan,
        (RemoteConnectionMode::Tailscale, _) => RemotePairingTransport::Tailscale,
        (RemoteConnectionMode::Both, current) => current,
    };
    host.settings_ui_mut().remote.setup_review = Some(review_of(&snapshot, transport));
}

fn confirm(host: &mut dyn SettingsHost, review: RemoteSetupReview) {
    if begin_pairing(host, review.transport, Some(review)) {
        close(host);
    } else {
        host.remote_refresh();
        refresh(host);
    }
}

/// The open review, or nothing.
pub(super) fn overlay<H: SettingsHost + 'static>(
    host: &H,
    snapshot: &RemoteSettingsSnapshot,
    viewport: (f32, f32),
    look: &Look,
) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().remote;
    let review = ui.setup_review.as_ref()?;
    let busy = ui.busy.as_deref();
    let host_label = local_computer_noun(host.platform());
    let description = if review.transport == RemotePairingTransport::Tailscale {
        "Aiden will turn on phone access, prepare its private connection through Tailscale, and show a one-time code."
            .to_owned()
    } else {
        format!(
            "Aiden will turn on phone access over your local network and show a one-time code. Your phone and {host_label} need to be on the same network."
        )
    };
    let note = |copy: String| text(copy).font(t.small).color(p.text2).wrap();
    let mut body = col().w_full().gap(12.0);
    if snapshot.status.connection_mode == RemoteConnectionMode::Both {
        body = body.child(
            col().w_full().gap(6.0).child(text("Connection method").font(t.small_strong).color(p.text)).child(
                radio_cards(
                    REVIEW_TRANSPORT_RADIO_KEY,
                    "Connection method",
                    &pairing_transport_choices(host_label),
                    review.transport.as_str(),
                    |s: &mut H, value: &str| {
                        let ui = &mut s.settings_ui_mut().remote;
                        if ui.busy.is_some() {
                            return;
                        }
                        ui.setup_error = None;
                        if let Some(review) = &mut ui.setup_review {
                            review.transport = if value == "tailscale" {
                                RemotePairingTransport::Tailscale
                            } else {
                                RemotePairingTransport::Lan
                            };
                        }
                    },
                    p,
                    t,
                ),
            ),
        );
    }
    let folders = if snapshot.approved_roots.is_empty() {
        "No additional folders approved for browsing.".to_owned()
    } else {
        snapshot.approved_roots.iter().map(|root| root.label.as_str()).collect::<Vec<_>>().join(", ")
    };
    body = body
        .child(note(format!(
            "Paired devices can use the workspaces and capabilities this {host_label} allows. Your AI keys stay on this {host_label}; requests still go to the AI service you choose."
        )))
        .child(note(
            "Keep Aiden running. Remove a device’s access here at any time. Closing the code window stops pairing; phone access stays on until you turn it off."
                .to_owned(),
        ))
        .child(note(format!(
            "Existing permitted workspaces{} stay unchanged.",
            if host.remote_access_bots_enabled() { " and Bot access" } else { "" }
        )))
        .child(disclosure(
            FOLDER_REVIEW_KEY,
            "Review folder browsing access",
            ui.folder_review_open,
            note(folders),
            |s: &mut H| {
                let ui = &mut s.settings_ui_mut().remote;
                ui.folder_review_open = !ui.folder_review_open;
            },
            p,
            t,
        ));
    if let Some(err) = &ui.setup_error {
        body = body.child(
            col()
                .role("alert")
                .w_full()
                .radius(RADII.card)
                .fill(p.status(Tone::Red).surface)
                .padding(12.0)
                .child(text(err.clone()).font(t.small).color(p.text).wrap()),
        );
    }
    let reviewed = review.clone();
    let footer = dialog_footer(
        DialogActions {
            key: SETUP_REVIEW_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some(if busy == Some("pairing") {
                "Preparing connection…"
            } else {
                "Enable and show code"
            }),
            confirm_hidden: false,
            confirm_disabled: busy.is_some(),
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| close(s)),
            on_confirm: Box::new(move |s: &mut H, _tx: &mut Tx| confirm(s, reviewed.clone())),
        },
        &ui.setup_review_dialog,
        p,
        t,
    );
    Some(dialog(
        DialogFrame {
            key: SETUP_REVIEW_DIALOG_KEY,
            title: &format!("Connect your phone to this {host_label}?"),
            description: Some(&description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &ui.setup_review_dialog,
        body,
        Some(footer),
        |s: &mut H, _tx: &mut Tx| close(s),
        &look.m,
        p,
        t,
    ))
}

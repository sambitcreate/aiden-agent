//! The dialogs of Settings → Connections → Remote Access: pairing, moving the port, taking over a
//! route, and removing a device or a folder.

use super::setup_review;
use super::view::{
    COPY_ADDRESS_KEY, COPY_CODE_KEY, MOVE_PORT_DIALOG_KEY, PAIRING_DIALOG_KEY, PAIRING_QR_KEY, REMOVE_ROOT_DIALOG_KEY,
    REVOKE_DIALOG_KEY, TAKEOVER_DIALOG_KEY, begin_pairing, dismiss_pairing, friendly_tailscale_error,
    pairing_verification_code,
};
use crate::remote_access::{
    PairingBadgeTone, RemotePairingLifecycle, RemotePairingTransport, effective_remote_pairing_lifecycle,
    evaluate_remote_pairing_lifecycle, local_computer_noun, pairing_request_seconds_left, remote_pairing_presentation,
};
use crate::{Look, SettingsHost};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, alert_dialog, dialog, dialog_footer,
};
use aiden_ui::components::text::{BadgeColor, badge};
use rune::{El, Tx, col, el, row, text};

/// The page's dialogs. The Settings shell mounts them at its root, so they centre in the window
/// and not in the scrolled content column.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let ui = &host.settings_ui().remote;
    let Some(Ok(snapshot)) = host.remote_access_snapshot() else { return Vec::new() };
    let host_label = local_computer_noun(host.platform());
    let busy = ui.busy.as_deref();
    let now_ms = host.remote_now_ms();
    let mut open = Vec::new();
    let viewport = (host.viewport_width().max(600.0), host.settings_viewport_height());

    // Modal 1: Guided setup review dialog
    open.extend(setup_review::overlay(host, &snapshot, viewport, look));

    // Modal 2: Pairing QR & setup code dialog
    if let Some(ref pairing) = ui.pairing {
        let pairing_seconds = pairing_request_seconds_left(&pairing.expires_at, now_ms);
        let lifecycle = evaluate_remote_pairing_lifecycle(
            &pairing.pairing_session_id,
            snapshot.pairing.as_ref(),
            &snapshot.devices,
        );
        let effective = effective_remote_pairing_lifecycle(lifecycle, pairing_seconds);
        let pres = remote_pairing_presentation(&effective, pairing_seconds);
        let pairing_transport = if pairing.endpoint.contains(".ts.net/") {
            RemotePairingTransport::Tailscale
        } else {
            RemotePairingTransport::Lan
        };
        let desc = match effective {
            RemotePairingLifecycle::Finishing { .. } => {
                "The code was accepted. Keep Aiden On The Go open while it finishes connecting."
            }
            RemotePairingLifecycle::Failed => {
                "This one-time code was consumed, but Aiden couldn't create the connection. Close and try again."
            }
            RemotePairingLifecycle::Expired => "This one-time code expired. Create a new code to continue.",
            _ => "Scan the QR or enter the one-time setup code in Aiden On The Go. Do not share either one.",
        };
        let qr_alt = if pres.qr_disabled { "Consumed Aiden pairing QR code" } else { "One-time Aiden pairing QR code" };
        let qr_box = if let Some(ref img) = ui.pairing_qr {
            let mut img_el = el()
                .key(PAIRING_QR_KEY)
                .role("img")
                .label(qr_alt)
                .size(256.0, 256.0)
                .radius(RADII.card)
                .pixels(img.pixels());
            if pres.qr_disabled {
                img_el = img_el.opacity(0.3);
            }
            let mut wrap = col().items_center().justify_center().size(256.0, 256.0).child(img_el);
            if matches!(effective, RemotePairingLifecycle::Finishing { .. }) {
                wrap = wrap.child(
                    col()
                        .key("remote-pairing-finishing-status")
                        .role("status")
                        .items_center()
                        .gap(8.0)
                        .child(text("Finishing connection").font(t.strong).color(p.text)),
                );
            }
            wrap
        } else {
            el().size(256.0, 256.0).radius(RADII.card).fill(p.well)
        };
        let endpoint_to_copy = pairing.endpoint.clone();
        let code_to_copy = pairing.manual_code.clone();
        let addr_card = col()
            .w_full()
            .radius(RADII.control)
            .fill(p.well)
            .px(16.0)
            .py(12.0)
            .gap(4.0)
            .child(
                text(if pairing_transport == RemotePairingTransport::Tailscale {
                    "Private Tailscale address"
                } else {
                    "Nearby computer address"
                })
                .font(t.small)
                .color(p.text2),
            )
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .child(text(pairing.endpoint.clone()).font(t.code).color(p.text).grow(1.0).min_w(0.0).wrap())
                    .child(
                        Button::new(COPY_ADDRESS_KEY, "Copy")
                            .aria_label("Copy computer address")
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .on_press(move |s: &mut H, tx: &mut Tx| {
                                drop(s.remote_copy_to_clipboard(&endpoint_to_copy, tx));
                            })
                            .build(p, t),
                    ),
            );
        let mut code_row = row().w_full().items_center().justify_between().gap(12.0).child(
            col().grow(1.0).min_w(0.0).child(text("Enter this code instead").font(t.small).color(p.text2)).child(
                text(if pres.qr_disabled { "Code unavailable".to_owned() } else { pairing.manual_code.clone() })
                    .font(t.heading2)
                    .color(p.text),
            ),
        );
        if !pres.qr_disabled {
            code_row = code_row.child(
                Button::new(COPY_CODE_KEY, "Copy")
                    .aria_label("Copy setup code")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut H, tx: &mut Tx| {
                        drop(s.remote_copy_to_clipboard(&code_to_copy, tx));
                    })
                    .build(p, t),
            );
        }
        let code_hint = if pairing_transport == RemotePairingTransport::Tailscale {
            "Enter this private address and the setup code on your phone or tablet.".to_owned()
        } else {
            format!("Select this discovered {host_label}, then enter the setup code on your phone or tablet.")
        };
        let code_card = col()
            .key("remote-pairing-manual-code")
            .role("group")
            .label("Manual pairing setup code")
            .w_full()
            .radius(RADII.control)
            .fill(p.well)
            .px(16.0)
            .py(12.0)
            .gap(8.0)
            .child(code_row)
            .child(text(code_hint).font(t.small).color(p.text2).wrap());
        let cert_line = if pres.qr_disabled {
            format!("Certificate check {} · {}.", pairing_verification_code(pairing), pres.badge)
        } else {
            format!("Certificate check {} · Expires in {pairing_seconds} seconds.", pairing_verification_code(pairing))
        };
        let badge_color = match pres.tone {
            PairingBadgeTone::Blue => BadgeColor::Blue,
            PairingBadgeTone::Red => BadgeColor::Red,
        };
        let body = col()
            .w_full()
            .items_center()
            .gap(12.0)
            .child(qr_box)
            .child(badge(pres.badge.clone(), badge_color, false, p, t))
            .child(addr_card)
            .child(code_card)
            .child(text(cert_line).key("remote-pairing-cert-status").role("status").font(t.small).color(p.text2));
        let can_retry = matches!(effective, RemotePairingLifecycle::Expired | RemotePairingLifecycle::Failed);
        let footer = dialog_footer(
            DialogActions {
                key: PAIRING_DIALOG_KEY,
                cancel_label: Some("Close"),
                confirm_label: Some("Create new code"),
                confirm_hidden: !can_retry,
                confirm_disabled: busy.is_some(),
                confirm_destructive: false,
                on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| {
                    dismiss_pairing(s);
                }),
                on_confirm: Box::new(move |s: &mut H, _tx: &mut Tx| {
                    let _ = begin_pairing(s, pairing_transport, None);
                }),
            },
            &ui.pairing_dialog,
            p,
            t,
        );
        open.push(dialog(
            DialogFrame {
                key: PAIRING_DIALOG_KEY,
                title: "Pair Aiden On The Go",
                description: Some(desc),
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport,
            },
            &ui.pairing_dialog,
            body,
            Some(footer),
            |s: &mut H, _tx: &mut Tx| dismiss_pairing(s),
            m,
            p,
            t,
        ));
    }

    // Modal 3: Move port AlertDialog
    if ui.move_port_review {
        let footer = dialog_footer(
            DialogActions {
                key: MOVE_PORT_DIALOG_KEY,
                cancel_label: Some("Cancel"),
                confirm_label: Some("Use Another Port"),
                confirm_hidden: false,
                confirm_disabled: busy == Some("movePort"),
                confirm_destructive: false,
                on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().remote;
                    ui.move_port_review = false;
                    ui.move_port_dialog.open = false;
                }),
                on_confirm: Box::new(|s: &mut H, _tx: &mut Tx| match s.remote_move_to_available_port() {
                    Ok(_) => {
                        let ui = &mut s.settings_ui_mut().remote;
                        ui.move_port_review = false;
                        ui.move_port_dialog.open = false;
                    }
                    Err(err) => s.toast_error(&err, None),
                }),
            },
            &ui.move_port_dialog,
            p,
            t,
        );
        let desc = format!(
            "Aiden will choose an available private port and keep your device credentials. Previously paired devices may need to discover this {host_label} again on the local network. If this profile owns a Tailscale Serve route, disconnect that route first."
        );
        open.push(alert_dialog(
            AlertFrame {
                key: MOVE_PORT_DIALOG_KEY,
                title: "Move this Remote Access endpoint?",
                description: Some(&desc),
                layer: DialogLayer::Modal,
                viewport,
            },
            &ui.move_port_dialog,
            None,
            footer,
            |s: &mut H, _tx: &mut Tx| {
                let ui = &mut s.settings_ui_mut().remote;
                ui.move_port_review = false;
                ui.move_port_dialog.open = false;
            },
            m,
            p,
            t,
        ));
    }

    // Modal 4: Tailscale takeover AlertDialog
    if let Some(ref review) = ui.takeover_review {
        let token = review.token.clone();
        let footer = dialog_footer(
            DialogActions {
                key: TAKEOVER_DIALOG_KEY,
                cancel_label: Some("Cancel"),
                confirm_label: Some("Take Over"),
                confirm_hidden: false,
                confirm_disabled: busy == Some("tailscaleTakeover"),
                confirm_destructive: false,
                on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().remote;
                    ui.takeover_review = None;
                    ui.takeover_dialog.open = false;
                }),
                on_confirm: Box::new(move |s: &mut H, _tx: &mut Tx| {
                    let label = local_computer_noun(s.platform());
                    match s.remote_take_over_tailscale(&token) {
                        Ok(_) => {
                            let ui = &mut s.settings_ui_mut().remote;
                            ui.takeover_review = None;
                            ui.takeover_dialog.open = false;
                            s.toast_success("This Aiden profile now owns the mobile route.", None);
                        }
                        Err(err) => {
                            let ui = &mut s.settings_ui_mut().remote;
                            ui.takeover_review = None;
                            ui.takeover_dialog.open = false;
                            s.toast_error(&friendly_tailscale_error(&err, label), None);
                        }
                    }
                }),
            },
            &ui.takeover_dialog,
            p,
            t,
        );
        open.push(alert_dialog(
            AlertFrame {
                key: TAKEOVER_DIALOG_KEY,
                title: "Take over Aiden’s mobile route?",
                description: Some("Previous target failed health checks. Replaces only /api/aiden/v1; other Serve handlers, Funnel, and LAN stay intact."),
                layer: DialogLayer::Modal,
                viewport,
            },
            &ui.takeover_dialog,
            None,
            footer,
            |s: &mut H, _tx: &mut Tx| {
                let ui = &mut s.settings_ui_mut().remote;
                ui.takeover_review = None;
                ui.takeover_dialog.open = false;
            },
            m,
            p,
            t,
        ));
    }

    // Modal 5: Revoke device AlertDialog
    if let Some(ref dev) = ui.revoke_device {
        let dev_id = dev.id.clone();
        let desc = format!("“{}” will immediately lose Remote Access. Pair it again to restore access.", dev.name);
        let footer = dialog_footer(
            DialogActions {
                key: REVOKE_DIALOG_KEY,
                cancel_label: Some("Cancel"),
                confirm_label: Some("Remove access"),
                confirm_hidden: false,
                confirm_disabled: busy == Some("revoke"),
                confirm_destructive: true,
                on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().remote;
                    ui.revoke_device = None;
                    ui.revoke_dialog.open = false;
                }),
                on_confirm: Box::new(move |s: &mut H, _tx: &mut Tx| {
                    if let Err(err) = s.remote_revoke_device(&dev_id) {
                        s.toast_error(&err, None);
                    }
                    let ui = &mut s.settings_ui_mut().remote;
                    ui.revoke_device = None;
                    ui.revoke_dialog.open = false;
                }),
            },
            &ui.revoke_dialog,
            p,
            t,
        );
        open.push(alert_dialog(
            AlertFrame {
                key: REVOKE_DIALOG_KEY,
                title: "Remove this device’s access?",
                description: Some(&desc),
                layer: DialogLayer::Modal,
                viewport,
            },
            &ui.revoke_dialog,
            None,
            footer,
            |s: &mut H, _tx: &mut Tx| {
                let ui = &mut s.settings_ui_mut().remote;
                ui.revoke_device = None;
                ui.revoke_dialog.open = false;
            },
            m,
            p,
            t,
        ));
    }

    // Modal 6: Remove approved root AlertDialog
    if let Some(ref root_id) = ui.remove_root_id {
        let id = root_id.clone();
        let footer = dialog_footer(
            DialogActions {
                key: REMOVE_ROOT_DIALOG_KEY,
                cancel_label: Some("Cancel"),
                confirm_label: Some("Remove"),
                confirm_hidden: false,
                confirm_disabled: busy == Some("removeRoot"),
                confirm_destructive: true,
                on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().remote;
                    ui.remove_root_id = None;
                    ui.remove_root_dialog.open = false;
                }),
                on_confirm: Box::new(move |s: &mut H, _tx: &mut Tx| {
                    if let Err(err) = s.remote_remove_approved_root(&id) {
                        s.toast_error(&err, None);
                    }
                    let ui = &mut s.settings_ui_mut().remote;
                    ui.remove_root_id = None;
                    ui.remove_root_dialog.open = false;
                }),
            },
            &ui.remove_root_dialog,
            p,
            t,
        );
        open.push(alert_dialog(
            AlertFrame {
                key: REMOVE_ROOT_DIALOG_KEY,
                title: "Remove this approved folder?",
                description: Some(
                    "Paired devices can no longer explore or add workspaces from this root. Existing workspaces stay.",
                ),
                layer: DialogLayer::Modal,
                viewport,
            },
            &ui.remove_root_dialog,
            None,
            footer,
            |s: &mut H, _tx: &mut Tx| {
                let ui = &mut s.settings_ui_mut().remote;
                ui.remove_root_id = None;
                ui.remove_root_dialog.open = false;
            },
            m,
            p,
            t,
        ));
    }

    open
}

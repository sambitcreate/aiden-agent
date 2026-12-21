//! Settings → Connections → Remote Access view (`renderer/components/settings/remote-access-settings.tsx`).

use std::rc::Rc;

use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards, switch};
use aiden_ui::components::field::{Focus, SelectSize, input, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, MenuEntry, MenuHandlers, MenuItem, alert_dialog,
    dialog, dialog_footer, info_hint_content, info_hint_trigger, menu,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, settings_disclosure};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, el, icon, row, text};

use crate::remote_access::{
    PairingBadgeTone, RemoteBeginPairingResult, RemoteConnectionMode, RemoteDeviceView, RemotePairingBootstrapView,
    RemotePairingLifecycle, RemotePairingTransport, RemoteSetupReview, RemoteStatusView,
    accept_connection_requests_field, effective_remote_pairing_lifecycle, evaluate_remote_pairing_lifecycle,
    group_remote_devices, local_computer_noun, pairing_request_seconds_left, remote_connection_summary,
    remote_device_type_label, remote_pairing_presentation, render_pairing_qr, this_computer_label,
};
use crate::widgets::{field, settings_group};
use crate::{Look, SettingsHost};

pub const REMOTE_PAGE_KEY: &str = "settings-remote-access-page";
pub const PHONE_SETUP_GROUP_KEY: &str = "remote-phone-setup";
pub const TRANSPORT_RADIO_KEY: &str = "remote-setup-transport";
pub const CONNECT_BUTTON_KEY: &str = "remote-connect-device";
pub const COMPUTER_DISCLOSURE_KEY: &str = "remote-computer-disclosure";
pub const SECURITY_HINT_KEY: &str = "remote-security-hint";
pub const ENABLE_SWITCH_KEY: &str = "remote-enable-switch";
pub const DISPLAY_NAME_INPUT_KEY: &str = "remote-display-name-input";
pub const DISPLAY_NAME_SAVE_KEY: &str = "remote-display-name-save";
pub const MOBILE_DEVICES_GROUP_KEY: &str = "remote-mobile-devices";
pub const ADD_DEVICE_BUTTON_KEY: &str = "remote-add-device";
pub const PREVIOUS_DEVICES_KEY: &str = "remote-previous-devices";
pub const CONNECTION_DISCLOSURE_KEY: &str = "remote-connection-disclosure";
pub const CONNECTION_MODE_SELECT_KEY: &str = "remote-connection-mode";
pub const USE_ANOTHER_PORT_KEY: &str = "remote-use-another-port";
pub const TAILSCALE_ACTION_KEY: &str = "remote-tailscale-action";
pub const WORKSPACE_DISCLOSURE_KEY: &str = "remote-workspace-disclosure";
pub const ADD_FOLDER_KEY: &str = "remote-add-folder";
pub const SETUP_REVIEW_DIALOG_KEY: &str = "remote-setup-review-dialog";
pub const PAIRING_DIALOG_KEY: &str = "remote-pairing-dialog";
pub const PAIRING_QR_KEY: &str = "remote-pairing-qr";
pub const COPY_ADDRESS_KEY: &str = "remote-copy-address";
pub const COPY_CODE_KEY: &str = "remote-copy-code";
pub const CREATE_NEW_CODE_KEY: &str = "remote-create-new-code";
pub const MOVE_PORT_DIALOG_KEY: &str = "remote-move-port-dialog";
pub const TAKEOVER_DIALOG_KEY: &str = "remote-takeover-dialog";
pub const REVOKE_DIALOG_KEY: &str = "remote-revoke-dialog";
pub const REMOVE_ROOT_DIALOG_KEY: &str = "remote-remove-root-dialog";

/// `pairingVerificationCode`: `pairing.serverSpkiSha256.slice(-9, -1).toUpperCase()`.
pub fn pairing_verification_code(pairing: &RemotePairingBootstrapView) -> String {
    let chars: Vec<char> = pairing.server_spki_sha256.chars().collect();
    let len = chars.len();
    if len < 2 {
        return String::new();
    }
    let start = len.saturating_sub(9);
    let end = len - 1;
    chars[start..end].iter().collect::<String>().to_ascii_uppercase()
}

/// `connectionModeLabel`.
pub const fn connection_mode_label(mode: RemoteConnectionMode) -> &'static str {
    match mode {
        RemoteConnectionMode::Lan => "Local Network",
        RemoteConnectionMode::Tailscale => "Tailscale",
        RemoteConnectionMode::Both => "Local Network + Tailscale",
    }
}

/// `tailscaleRouteCopy`.
pub fn tailscale_route_copy(status: &RemoteStatusView, host_label: &str) -> (&'static str, String) {
    let err = status.tailscale_error_code.as_deref();
    match status.tailscale_route_state.as_str() {
        "owned" => {
            if err == Some("not_connected") {
                (
                    "Configured",
                    "This profile owns the route, but Tailscale is signed out. Sign in to make it reachable."
                        .to_owned(),
                )
            } else if err == Some("https_unavailable") {
                (
                    "Configured",
                    "This profile owns the route, but HTTPS is not available for this Tailscale name.".to_owned(),
                )
            } else {
                (
                    if status.enabled { "Connected" } else { "Configured" },
                    "This Aiden profile owns the mobile route.".to_owned(),
                )
            }
        }
        "available" => {
            if err == Some("permission_denied") {
                (
                    "Permission needed",
                    "Run `sudo tailscale set --operator=$USER` in a terminal, then connect again.".to_owned(),
                )
            } else {
                ("Available", format!("The Aiden mobile route is available on this {host_label}."))
            }
        }
        "other_aiden_live" => (
            "In use",
            format!(
                "Another running Aiden profile owns this {host_label}’s mobile route. Stop or disconnect it before connecting here."
            ),
        ),
        "other_aiden_stale" => (
            "Previous route found",
            "A previous Aiden profile left this route behind. Review it before taking over.".to_owned(),
        ),
        "unrelated_conflict" => (
            "Path unavailable",
            "The Aiden path has an unrecognized Serve configuration. Aiden will not replace it.".to_owned(),
        ),
        "funnel_conflict" => (
            "Funnel conflict",
            "Tailscale Funnel is enabled on this HTTPS listener. Disable Funnel yourself before connecting Aiden."
                .to_owned(),
        ),
        "reconciliation_required" => (
            "Verification needed",
            "Tailscale did not confirm the last route update. Verify its exact result before continuing.".to_owned(),
        ),
        _ => {
            let badge_label = if err == Some("not_installed") || !status.tailscale_installed {
                "Tailscale not found"
            } else if err == Some("not_connected") {
                "Sign in required"
            } else if err == Some("https_unavailable") {
                "HTTPS unavailable"
            } else if err == Some("permission_denied") {
                "Permission needed"
            } else {
                "Unavailable"
            };
            let desc = if err == Some("not_installed") || !status.tailscale_installed {
                "Install Tailscale to use this connection method."
            } else if err == Some("not_connected") {
                "Open Tailscale and sign in before connecting Aiden’s mobile route."
            } else if err == Some("https_unavailable") {
                "Enable HTTPS for this Tailscale device name, then try again."
            } else if err == Some("permission_denied") {
                "Run `sudo tailscale set --operator=$USER` in a terminal, then connect again."
            } else {
                "Aiden couldn’t safely inspect the current Tailscale Serve configuration."
            };
            (badge_label, desc.to_owned())
        }
    }
}

/// `friendlyTailscaleError`.
pub fn friendly_tailscale_error(raw: &str, host_label: &str) -> String {
    let mut message = raw.trim();
    if let Some(rest) = message.strip_prefix("Error invoking remote method ")
        && let Some((_, after)) = rest.split_once(": ")
    {
        message = after.trim();
    }
    if let Some(rest) = message.strip_prefix("Error: ") {
        message = rest.trim();
    }
    if message.contains("tailscale_route_live") {
        return "Another Aiden profile is active on this route. Nothing was changed.".to_owned();
    }
    if message.contains("tailscale_takeover_changed") || message.contains("tailscale_takeover_expired") {
        return "The route changed or this review expired. Review it again before taking over.".to_owned();
    }
    if message.contains("tailscale_funnel_conflict") {
        return "Tailscale Funnel is using this listener. Aiden did not change it.".to_owned();
    }
    if message.contains("tailscale_route_conflict") {
        return "This Serve path is already in use. Aiden did not change it.".to_owned();
    }
    if message.contains("tailscale_ownership_commit_failed") {
        return "Aiden restored the previous route because it couldn’t save ownership.".to_owned();
    }
    if message.contains("tailscale_route_recovery_failed") {
        return "Aiden couldn’t verify route recovery. Check Tailscale Serve before trying again.".to_owned();
    }
    if message.contains("tailscale_route_outcome_unknown") {
        return "Tailscale reported an uncertain route update. Aiden did not save ownership; inspect Serve before retrying."
            .to_owned();
    }
    if message.contains("tailscale_reconciliation_conflict") {
        return "The route changed after the uncertain update. Aiden left it untouched; inspect Tailscale Serve."
            .to_owned();
    }
    if message.contains("tailscale_reconciliation_unhealthy") {
        return "The route exists but this Aiden service did not answer its health check. Nothing was claimed."
            .to_owned();
    }
    if message.contains("tailscale_reconciliation_required") {
        return "Verify the previous Tailscale update before starting another route change.".to_owned();
    }
    if message.contains("tailscale_not_installed") {
        return format!(
            "Install Tailscale on this {host_label} and your phone, then sign in to the same private network. You can also choose On the same Wi-Fi."
        );
    }
    if message.contains("tailscale_not_connected") {
        return "Open Tailscale and sign in before connecting Aiden.".to_owned();
    }
    if message.contains("tailscale_https_unavailable") {
        return "Enable HTTPS for this Tailscale device name before connecting Aiden.".to_owned();
    }
    if message.contains("tailscale_permission_denied") {
        return "On Linux, allow your user to manage Tailscale once with: sudo tailscale set --operator=$USER"
            .to_owned();
    }
    if message.contains("tailscale_route_busy") {
        return format!(
            "Another Aiden profile is updating this {host_label}’s mobile route. Wait a moment and try again."
        );
    }
    if !message.is_empty() && !message.starts_with("tailscale_") {
        message.to_owned()
    } else {
        "Aiden couldn’t safely update the Tailscale route.".to_owned()
    }
}

/// Closes any open pairing window when leaving Settings or unmounting Remote Access.
pub fn close_open_pairing(host: &mut dyn SettingsHost) {
    let session_id = {
        let ui = &mut host.settings_ui_mut().remote;
        let id = ui.pairing.take().map(|p| p.pairing_session_id);
        ui.pairing_qr = None;
        ui.pairing_dialog.open = false;
        ui.observed_pairing_session = None;
        id
    };
    if let Some(id) = session_id {
        drop(host.remote_close_pairing(&id));
    }
}

/// Drives the page's live `remote:get` poll (`aidenRemoteSettingsQueryOptions(true)`, mounted
/// while Settings → Remote Access is on screen): mounting fetches at once, then every
/// `AIDEN_REMOTE_LIVE_POLL_MS`; each fetch re-reads the host and re-runs
/// [`sync_remote_snapshot`] so a finished, replaced or closed pairing window settles. Returns
/// whether a fetch ran and when the next one is due (epoch ms).
pub fn tick_live_poll(host: &mut dyn SettingsHost, on_page: bool, now_ms: u64) -> (bool, Option<u64>) {
    let activity = crate::remote_access::WindowActivity::active();
    let ui = &mut host.settings_ui_mut().remote;
    let before = ui.poller.fetches();
    if on_page && !ui.live_poll_mounted {
        ui.live_poll_mounted = true;
        ui.poller.mount(true, now_ms, activity);
    } else if !on_page && ui.live_poll_mounted {
        ui.live_poll_mounted = false;
        ui.poller.unmount(true, now_ms, activity);
    }
    if ui.live_poll_mounted {
        ui.poller.tick(now_ms, activity);
    }
    let fetched = ui.poller.fetches() != before;
    let due = if ui.live_poll_mounted { ui.poller.next_due_ms() } else { None };
    if fetched {
        host.remote_refresh();
        sync_remote_snapshot(host);
    }
    (fetched, due)
}

/// Synchronizes transient Remote Access UI state against the latest snapshot (mirrors the
/// React `useEffect`s for `displayNameDraft`, `takeoverReview`, and `pairingLifecycle`).
pub fn sync_remote_snapshot(host: &mut dyn SettingsHost) {
    let Some(Ok(snapshot)) = host.remote_access_snapshot() else {
        return;
    };
    let host_label = local_computer_noun(host.platform());
    let mut close_session: Option<String> = None;
    let mut toast_msg: Option<(bool, String)> = None;

    {
        let ui = &mut host.settings_ui_mut().remote;
        if ui.display_name_synced_from.as_deref() != Some(snapshot.display_name.as_str()) {
            ui.display_name_draft = TextEdit::new(&snapshot.display_name);
            ui.display_name_synced_from = Some(snapshot.display_name.clone());
        }
        if snapshot.status.tailscale_route_state != "other_aiden_stale" {
            ui.takeover_review = None;
            ui.takeover_dialog.open = false;
        }
        if let Some(pairing) = ui.pairing.clone() {
            let matches_current = snapshot.pairing.as_ref().is_some_and(|p| p.session_id == pairing.pairing_session_id);
            if matches_current {
                ui.observed_pairing_session = Some(pairing.pairing_session_id.clone());
            } else if ui.observed_pairing_session.as_deref() == Some(pairing.pairing_session_id.as_str())
                && ui.busy.as_deref() != Some("closingPairing")
            {
                ui.pairing = None;
                ui.pairing_qr = None;
                ui.pairing_dialog.open = false;
                ui.observed_pairing_session = None;
                let msg = if snapshot.pairing.is_some() {
                    "This pairing code was replaced by a newer pairing window.".to_owned()
                } else {
                    format!("This pairing window was closed on this {host_label}.")
                };
                toast_msg = Some((false, msg));
            }
            if ui.pairing.is_some() {
                let lifecycle = evaluate_remote_pairing_lifecycle(
                    &pairing.pairing_session_id,
                    snapshot.pairing.as_ref(),
                    &snapshot.devices,
                );
                match lifecycle {
                    RemotePairingLifecycle::Cancelled { .. } => {
                        ui.pairing = None;
                        ui.pairing_qr = None;
                        ui.pairing_dialog.open = false;
                        close_session = Some(pairing.pairing_session_id);
                        toast_msg = Some((false, "Pairing was cancelled because this device was revoked.".to_owned()));
                    }
                    RemotePairingLifecycle::Connected { device }
                        if ui.completed_pairing_device_id.as_deref() != Some(device.id.as_str()) =>
                    {
                        ui.completed_pairing_device_id = Some(device.id.clone());
                        ui.pairing = None;
                        ui.pairing_qr = None;
                        ui.pairing_dialog.open = false;
                        ui.highlighted_device_id = Some(device.id);
                        close_session = Some(pairing.pairing_session_id);
                        toast_msg = Some((true, format!("{} connected.", device.name)));
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(session_id) = close_session
        && host.remote_close_pairing(&session_id).is_err()
        && toast_msg.as_ref().is_some_and(|(ok, _)| *ok)
    {
        toast_msg = Some((false, "The device connected, but Aiden couldn't close the pairing window.".to_owned()));
    }
    if let Some((ok, msg)) = toast_msg {
        if ok {
            host.toast_success(&msg, None);
        } else {
            host.toast_error(&msg, None);
        }
    }
}

fn begin_pairing(
    host: &mut dyn SettingsHost,
    transport: RemotePairingTransport,
    review: Option<RemoteSetupReview>,
) -> bool {
    if host.settings_ui().remote.busy.is_some() {
        return false;
    }
    let host_label = local_computer_noun(host.platform());
    {
        let ui = &mut host.settings_ui_mut().remote;
        ui.setup_error = None;
        ui.busy = Some("pairing".to_owned());
        ui.completed_pairing_device_id = None;
        ui.observed_pairing_session = None;
    }
    let result = match review {
        Some(ref rev) => host.remote_setup_pairing(transport, rev),
        None => host.remote_begin_pairing(transport),
    };
    host.settings_ui_mut().remote.busy = None;
    match result {
        Ok(RemoteBeginPairingResult::TlsEndpointFailure { message, .. }) => {
            host.toast_error(&message, None);
            false
        }
        Ok(RemoteBeginPairingResult::Bootstrap(bootstrap)) => {
            let qr = render_pairing_qr(&bootstrap.qr_payload);
            let ui = &mut host.settings_ui_mut().remote;
            ui.observed_pairing_session = Some(bootstrap.pairing_session_id.clone());
            ui.pairing_qr = qr;
            ui.pairing = Some(bootstrap);
            ui.pairing_dialog.open = true;
            true
        }
        Err(err) => {
            let message = friendly_tailscale_error(&err, host_label);
            host.settings_ui_mut().remote.setup_error = Some(message.clone());
            host.toast_error(&message, None);
            false
        }
    }
}

fn friendly_timestamp(timestamp_ms: i64) -> String {
    if timestamp_ms <= 0 {
        return "recently".to_owned();
    }
    let secs = timestamp_ms.div_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    let month = match m {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    };
    format!("{month} {d}, {year}, {hour:02}:{minute:02}")
}

fn display_name_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    let ui = &mut host.settings_ui_mut().remote;
    if ui.display_name_synced_from.is_none() {
        ui.display_name_synced_from = Some(String::new());
    }
    if ui.display_name_draft.text.chars().count() > 80 {
        // `maxLength={80}`; `replace_text` keeps keyboard focus in the field.
        let truncated: String = ui.display_name_draft.text.chars().take(80).collect();
        ui.display_name_draft.replace_text(truncated);
    }
    &mut ui.display_name_draft
}

fn set_display_name_focus(host: &mut dyn SettingsHost, on: bool) {
    if on
        && host.settings_ui().remote.display_name_synced_from.is_none()
        && let Some(Ok(snap)) = host.remote_access_snapshot()
    {
        let ui = &mut host.settings_ui_mut().remote;
        ui.display_name_draft = TextEdit::new(&snap.display_name);
        ui.display_name_synced_from = Some(snap.display_name);
    }
    host.settings_ui_mut().remote.display_name_focused = on;
}

fn device_row<H: SettingsHost + 'static>(
    device: &RemoteDeviceView,
    state: &'static str,
    highlighted: bool,
    allow_revoke: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let timestamp =
        if state == "previous" { device.revoked_at.unwrap_or(device.last_seen_at) } else { device.last_seen_at };
    let subtitle = if state == "pending" {
        format!("{} · Finishing connection", remote_device_type_label(&device.device_type))
    } else {
        let verb = if state == "previous" { "Removed" } else { "Last seen" };
        format!("{} · {verb} {}", remote_device_type_label(&device.device_type), friendly_timestamp(timestamp))
    };
    let status_badge = match state {
        "active" => badge("Active", BadgeColor::Green, false, p, t),
        "pending" => badge("Finishing", BadgeColor::Blue, false, p, t),
        "inactive" => badge("Inactive", BadgeColor::Gray, false, p, t),
        _ => badge("Previous", BadgeColor::Gray, false, p, t),
    };
    let mut r = row()
        .key(format!("remote-device-{}", device.id))
        .w_full()
        .items_center()
        .gap(12.0)
        .padding(16.0)
        .fill(if highlighted { p.list_selection } else { aiden_ui::pal::CLEAR })
        .child(icon(&aiden_icons::lucide::SMARTPHONE, 16.0).color(p.text2))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(device.name.clone()).font(t.small_strong).color(p.text).truncate())
                .child(text(subtitle).font(t.small).color(p.text2).wrap()),
        )
        .child(status_badge);
    if allow_revoke {
        let dev = device.clone();
        r = r.child(
            Button::new(format!("remote-revoke-{}", device.id), "Remove access")
                .size(Size::Small)
                .variant(Variant::Transparent)
                .on_press(move |s: &mut H, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().remote;
                    ui.revoke_device = Some(dev.clone());
                    ui.revoke_dialog.open = true;
                })
                .build(p, t),
        );
    }
    r
}

/// The body of Settings → Connections → Remote Access.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    if host.remote_access_loading() {
        return col().key(REMOTE_PAGE_KEY).w_full().child(text("Checking Remote Access").font(t.small).color(p.text2));
    }
    let snapshot = match host.remote_access_snapshot() {
        Some(Ok(snap)) => snap,
        Some(Err(err)) => {
            return col().key(REMOTE_PAGE_KEY).w_full().child(
                col()
                    .role("alert")
                    .w_full()
                    .radius(RADII.card)
                    .fill(p.status(Tone::Red).surface)
                    .padding(16.0)
                    .gap(4.0)
                    .child(text("Remote Access is unavailable").font(t.strong).color(p.text))
                    .child(text(err).font(t.small).color(p.text2).wrap()),
            );
        }
        None => {
            return col().key(REMOTE_PAGE_KEY).w_full().child(
                col()
                    .role("alert")
                    .w_full()
                    .radius(RADII.card)
                    .fill(p.status(Tone::Red).surface)
                    .padding(16.0)
                    .gap(4.0)
                    .child(text("Remote Access is unavailable").font(t.strong).color(p.text))
                    .child(text("Aiden couldn't read its remote settings.").font(t.small).color(p.text2).wrap()),
            );
        }
    };

    let platform = host.platform();
    let host_label = local_computer_noun(platform);
    let bots_enabled = host.remote_access_bots_enabled();
    let ui = &host.settings_ui().remote;
    let status = &snapshot.status;
    let busy = ui.busy.as_deref();
    let now_ms = host.remote_now_ms();

    let transport_allows_lan = matches!(status.connection_mode, RemoteConnectionMode::Lan | RemoteConnectionMode::Both);
    let transport_allows_tailscale =
        matches!(status.connection_mode, RemoteConnectionMode::Tailscale | RemoteConnectionMode::Both);
    let groups = group_remote_devices(&snapshot.devices, now_ms, status.running);
    let (ts_badge, ts_desc) = tailscale_route_copy(status, host_label);
    let can_pair_lan = transport_allows_lan && status.running;
    let can_pair_tailscale =
        status.enabled && status.running && transport_allows_tailscale && status.tailscale_connected;
    let mut available_transports = Vec::new();
    if can_pair_lan {
        available_transports.push(RemotePairingTransport::Lan);
    }
    if can_pair_tailscale {
        available_transports.push(RemotePairingTransport::Tailscale);
    }
    let summary =
        remote_connection_summary(status.enabled, status.running, status.error.as_deref(), groups.active.len());
    let local_service_only = status.running && transport_allows_tailscale && !status.tailscale_connected;
    let connection_summary = if local_service_only {
        format!("Local ready · {ts_badge}")
    } else if status.running {
        "Ready".to_owned()
    } else {
        summary.clone()
    };
    let technical_status = if local_service_only {
        "Local service ready".to_owned()
    } else if status.running {
        "Ready".to_owned()
    } else {
        summary.clone()
    };

    let selected_transport = ui.setup_transport.unwrap_or(match status.connection_mode {
        RemoteConnectionMode::Lan => RemotePairingTransport::Lan,
        RemoteConnectionMode::Tailscale | RemoteConnectionMode::Both => RemotePairingTransport::Tailscale,
    });
    let selected_ready = match selected_transport {
        RemotePairingTransport::Lan => can_pair_lan,
        RemotePairingTransport::Tailscale => can_pair_tailscale,
    };
    let has_saved_connection = !snapshot.devices.is_empty();

    // 1. Phone setup group
    let setup_cards = vec![
        ChoiceCard {
            value: "tailscale".to_owned(),
            title: "Away from home".to_owned(),
            description: format!("Uses Tailscale on your {host_label} and phone."),
            badge: None,
        },
        ChoiceCard {
            value: "lan".to_owned(),
            title: "On the same Wi-Fi".to_owned(),
            description: "No Tailscale needed. Use the same local network.".to_owned(),
            badge: None,
        },
    ];
    let radios = radio_cards(
        TRANSPORT_RADIO_KEY,
        "Where will you use Aiden?",
        &setup_cards,
        selected_transport.as_str(),
        |s: &mut H, val: &str| {
            let ui = &mut s.settings_ui_mut().remote;
            if ui.busy.is_some() {
                return;
            }
            ui.setup_transport =
                Some(if val == "tailscale" { RemotePairingTransport::Tailscale } else { RemotePairingTransport::Lan });
            ui.setup_error = None;
        },
        p,
        t,
    );
    let snap_instance = snapshot.instance_id.clone();
    let snap_enabled = status.enabled;
    let snap_mode = status.connection_mode;
    let connect_label = if busy == Some("pairing") {
        "Preparing connection…"
    } else if has_saved_connection {
        "Add device"
    } else {
        "Connect a device"
    };
    let connect_btn = Button::new(CONNECT_BUTTON_KEY, connect_label)
        .size(Size::Small)
        .variant(Variant::Accent)
        .icon(&aiden_icons::lucide::SMARTPHONE)
        .disabled(busy.is_some())
        .on_press(move |s: &mut H, _tx: &mut Tx| {
            if selected_ready {
                let _ = begin_pairing(s, selected_transport, None);
                return;
            }
            let ui = &mut s.settings_ui_mut().remote;
            ui.setup_error = None;
            ui.setup_review = Some(RemoteSetupReview {
                transport: selected_transport,
                instance_id: snap_instance.clone(),
                enabled: snap_enabled,
                connection_mode: snap_mode,
            });
            ui.setup_review_dialog.open = true;
        })
        .build(p, t);
    let mut step1_body = col().w_full().gap(12.0).child(radios).child(row().child(connect_btn));
    if let Some(ref err) = ui.setup_error {
        step1_body = step1_body.child(
            col()
                .key("remote-setup-error")
                .role("alert")
                .w_full()
                .radius(RADII.card)
                .fill(p.status(Tone::Red).surface)
                .padding(12.0)
                .child(text(err.clone()).font(t.small).color(p.text).wrap()),
        );
    }
    let step1_desc = format!(
        "Use your {} from your phone or tablet while Aiden runs on this {host_label}.",
        if bots_enabled { "Bots and workspaces" } else { "workspaces" }
    );
    let step2_note = format!("Keep Aiden running on your {host_label}. You can remove a device’s access below.");
    let phone_setup = settings_group(
        PHONE_SETUP_GROUP_KEY,
        "Phone setup",
        None,
        vec![
            field("remote-step-1", "1. Connect your phone", Some(&step1_desc), step1_body, FieldLayout::Vertical, look),
            field(
                "remote-step-2",
                "2. Scan to finish",
                Some(
                    "Aiden prepares the connection and shows a one-time code. Scan it in Aiden On The Go, or enter the setup code instead.",
                ),
                text(step2_note).font(t.small).color(p.text2).wrap(),
                FieldLayout::Vertical,
                look,
            ),
        ],
        look,
    );

    // 2. This Mac / computer settings disclosure
    let hint_trigger = info_hint_trigger(SECURITY_HINT_KEY, "Remote Access security", ui.security_hint_open, p)
        .on_press(|s: &mut H| {
            let ui = &mut s.settings_ui_mut().remote;
            ui.security_hint_open = !ui.security_hint_open;
        });
    let summary_badge_color = if status.running {
        BadgeColor::Green
    } else if status.error.is_some() {
        BadgeColor::Red
    } else {
        BadgeColor::Gray
    };
    let next_enabled = !status.enabled;
    let enable_disabled = busy.is_some();
    let mut enable_sw = switch(
        ENABLE_SWITCH_KEY,
        "Enable Aiden Remote Access",
        status.enabled,
        move |s: &mut H| {
            if enable_disabled {
                return;
            }
            if let Err(err) = s.remote_set_enabled(next_enabled) {
                s.toast_error(&err, None);
            }
        },
        p,
    );
    if enable_disabled {
        enable_sw = enable_sw.disabled(true).opacity(0.45);
    }
    let enable_row = {
        let mut label_row = row()
            .items_center()
            .gap(6.0)
            .child(text(this_computer_label(platform)).font(t.regular).color(p.text))
            .child(hint_trigger);
        if ui.security_hint_open {
            let hint_copy = format!(
                "Aiden On The Go uses only the capabilities and folders approved on this {host_label}. Provider keys never leave Aiden."
            );
            label_row = label_row.child(info_hint_content(
                "remote-security-hint-content",
                SECURITY_HINT_KEY,
                &hint_copy,
                m,
                p,
                t,
            ));
        }
        row()
            .key("remote-enable-row")
            .w_full()
            .items_center()
            .px(16.0)
            .py(12.0)
            .gap(16.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(label_row)
                    .child(text("Connect Aiden On The Go while Aiden is running.").font(t.small).color(p.text2).wrap()),
            )
            .child(
                row()
                    .items_center()
                    .justify_end()
                    .gap(8.0)
                    .child(badge(summary.clone(), summary_badge_color, false, p, t))
                    .child(enable_sw),
            )
    };

    let identity_suffix = if snapshot.instance_id.len() >= 6 {
        &snapshot.instance_id[snapshot.instance_id.len() - 6..]
    } else {
        snapshot.instance_id.as_str()
    };
    let current_draft = if ui.display_name_synced_from.is_some() {
        ui.display_name_draft.text.clone()
    } else {
        snapshot.display_name.clone()
    };
    let name_trimmed = current_draft.trim().to_owned();
    let save_disabled = busy.is_some() || name_trimmed.is_empty() || name_trimmed == snapshot.display_name;
    let display_name_edit = if ui.display_name_synced_from.is_some() {
        ui.display_name_draft.clone()
    } else {
        TextEdit::new(&snapshot.display_name)
    };
    let name_input = input(
        DISPLAY_NAME_INPUT_KEY,
        "Computer display name",
        &display_name_edit,
        display_name_access::<H>,
        "",
        (false, busy.is_some()),
        Focus { focused: ui.display_name_focused, set: |h: &mut H, on| set_display_name_focus(h, on) },
        p,
        t,
    )
    .grow(1.0)
    .min_w(0.0);
    let save_name_btn = Button::new(DISPLAY_NAME_SAVE_KEY, "Save")
        .size(Size::Small)
        .disabled(save_disabled)
        .on_press(move |s: &mut H, _tx: &mut Tx| {
            let name = s.settings_ui().remote.display_name_draft.text.clone();
            if let Err(err) = s.remote_set_display_name(&name) {
                s.toast_error(&err, None);
            } else {
                s.settings_ui_mut().remote.display_name_synced_from = Some(name);
            }
        })
        .build(p, t);
    let mut computer_rows = col().w_full().child(enable_row);
    if let Some(accept) = status.accept_pairing_requests {
        computer_rows = computer_rows.child(accept_connection_requests_field(
            accept,
            host_label,
            busy == Some("pairingRequests"),
            busy.is_some(),
            |s: &mut H, next: bool| {
                if let Err(err) = s.remote_set_accept_pairing_requests(next) {
                    s.toast_error(&err, None);
                }
            },
            look,
        ));
    }
    let name_desc = format!("Shown on paired devices. Identity remains {identity_suffix}.");
    computer_rows = computer_rows.child(field(
        "remote-computer-name-row",
        "Computer name",
        Some(&name_desc),
        row().w_full().max_w(384.0).items_center().justify_end().gap(8.0).child(name_input).child(save_name_btn),
        FieldLayout::Trailing,
        look,
    ));
    if let Some(ref err) = status.error {
        computer_rows = computer_rows.child(
            row()
                .key("remote-status-error")
                .role("alert")
                .w_full()
                .items_start()
                .gap(8.0)
                .px(16.0)
                .py(12.0)
                .child(icon(&aiden_icons::lucide::TRIANGLE_ALERT, 16.0).color(p.status(Tone::Red).ink))
                .child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink).wrap()),
        );
    }
    let computer_disclosure = settings_disclosure(
        COMPUTER_DISCLOSURE_KEY,
        &format!("{} settings", this_computer_label(platform)),
        Some(&format!("{} · {summary}", snapshot.display_name)),
        None,
        ui.computer_disclosure_open,
        computer_rows,
        |s: &mut H| {
            let ui = &mut s.settings_ui_mut().remote;
            ui.computer_disclosure_open = !ui.computer_disclosure_open;
        },
        Chrome::Settings,
        p,
        t,
    );

    // 3. Mobile devices card
    let mut device_rows: Vec<El> = Vec::new();
    if has_saved_connection {
        let add_control = if available_transports.len() <= 1 {
            let single = available_transports.first().copied();
            Button::new(ADD_DEVICE_BUTTON_KEY, "Add device")
                .size(Size::Small)
                .variant(Variant::Accent)
                .icon(&aiden_icons::lucide::PLUS)
                .disabled(single.is_none() || busy.is_some())
                .on_press(move |s: &mut H, _tx: &mut Tx| {
                    if let Some(tr) = single {
                        let _ = begin_pairing(s, tr, None);
                    }
                })
                .build(p, t)
        } else {
            let trigger = Button::new(ADD_DEVICE_BUTTON_KEY, "Add device")
                .size(Size::Small)
                .variant(Variant::Accent)
                .icon(&aiden_icons::lucide::PLUS)
                .disabled(busy.is_some())
                .on_press(|s: &mut H, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().remote;
                    ui.add_device_menu_open = !ui.add_device_menu_open;
                })
                .build(p, t);
            if ui.add_device_menu_open {
                let entries = vec![
                    MenuEntry::item(MenuItem::new("lan", "Local Network").icon(&aiden_icons::lucide::NETWORK)),
                    MenuEntry::item(MenuItem::new("tailscale", "Tailscale").icon(&aiden_icons::lucide::NETWORK)),
                ];
                let popup = menu(
                    "remote-add-device-menu",
                    ADD_DEVICE_BUTTON_KEY,
                    &entries,
                    None,
                    MenuHandlers {
                        select: Rc::new(|s: &mut H, id: &str, _tx: &mut Tx| {
                            s.settings_ui_mut().remote.add_device_menu_open = false;
                            let tr = if id == "tailscale" {
                                RemotePairingTransport::Tailscale
                            } else {
                                RemotePairingTransport::Lan
                            };
                            let _ = begin_pairing(s, tr, None);
                        }),
                        highlight: Rc::new(|_s: &mut H, _idx: Option<usize>| {}),
                        dismiss: Box::new(|s: &mut H, _tx: &mut Tx| {
                            s.settings_ui_mut().remote.add_device_menu_open = false;
                        }),
                    },
                    m,
                    p,
                    t,
                );
                row().child(trigger).child(popup)
            } else {
                trigger
            }
        };
        device_rows.push(field(
            "remote-add-device-row",
            "Add a device",
            Some("Scan a one-time code in Aiden On The Go. Pairing expires after five minutes."),
            row().justify_end().child(add_control),
            FieldLayout::Trailing,
            look,
        ));
    }
    if groups.active.is_empty() && groups.pending.is_empty() && groups.inactive.is_empty() {
        device_rows.push(
            col()
                .key("remote-devices-empty")
                .w_full()
                .padding(16.0)
                .child(text(format!("No devices are paired with this {host_label}.")).font(t.small).color(p.text2)),
        );
    } else {
        for dev in &groups.active {
            device_rows.push(device_row::<H>(
                dev,
                "active",
                ui.highlighted_device_id.as_deref() == Some(dev.id.as_str()),
                true,
                look,
            ));
        }
        for dev in &groups.pending {
            device_rows.push(device_row::<H>(
                dev,
                "pending",
                ui.highlighted_device_id.as_deref() == Some(dev.id.as_str()),
                true,
                look,
            ));
        }
        for dev in &groups.inactive {
            device_rows.push(device_row::<H>(
                dev,
                "inactive",
                ui.highlighted_device_id.as_deref() == Some(dev.id.as_str()),
                true,
                look,
            ));
        }
    }
    if !groups.previous.is_empty() {
        let mut prev_col = col().w_full().child(
            row()
                .key(PREVIOUS_DEVICES_KEY)
                .role("button")
                .label(format!("Previous connections {}", groups.previous.len()))
                .expanded(ui.previous_devices_open)
                .focusable(true)
                .w_full()
                .items_center()
                .justify_between()
                .px(16.0)
                .py(12.0)
                .hover_fill(p.list_hover)
                .focus_inset(p)
                .child(text("Previous connections").font(t.small_strong).color(p.text2))
                .child(
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(text(groups.previous.len().to_string()).font(t.small).color(p.text3))
                        .child(icon(&aiden_icons::lucide::CHEVRON_DOWN, 16.0).color(p.text3)),
                )
                .on_press(|s: &mut H| {
                    let ui = &mut s.settings_ui_mut().remote;
                    ui.previous_devices_open = !ui.previous_devices_open;
                }),
        );
        if ui.previous_devices_open {
            for dev in &groups.previous {
                prev_col = prev_col.child(device_row::<H>(dev, "previous", false, false, look));
            }
        }
        device_rows.push(prev_col);
    }
    let mobile_devices = settings_group(MOBILE_DEVICES_GROUP_KEY, "Mobile devices", None, device_rows, look);

    // 4. Connection disclosure
    let mode_trigger = select_trigger(
        CONNECTION_MODE_SELECT_KEY,
        "Remote Access connection mode",
        connection_mode_label(status.connection_mode),
        ui.connection_mode_menu_open,
        (SelectSize::Small, busy.is_some()),
        |s: &mut H| {
            let ui = &mut s.settings_ui_mut().remote;
            if ui.busy.is_none() {
                ui.connection_mode_menu_open = !ui.connection_mode_menu_open;
            }
        },
        p,
        t,
    );
    let mode_control = if ui.connection_mode_menu_open {
        let entries = vec![
            MenuEntry::item(MenuItem::new("lan", "Local Network")),
            MenuEntry::item(MenuItem::new("tailscale", "Tailscale")),
            MenuEntry::item(MenuItem::new("both", "Local Network + Tailscale")),
        ];
        let popup = menu(
            "remote-connection-mode-menu",
            CONNECTION_MODE_SELECT_KEY,
            &entries,
            None,
            MenuHandlers {
                select: Rc::new(|s: &mut H, id: &str, _tx: &mut Tx| {
                    s.settings_ui_mut().remote.connection_mode_menu_open = false;
                    if let Some(mode) = RemoteConnectionMode::parse(id)
                        && let Err(err) = s.remote_set_connection_mode(mode)
                    {
                        s.toast_error(&err, None);
                    }
                }),
                highlight: Rc::new(|_s: &mut H, _idx: Option<usize>| {}),
                dismiss: Box::new(|s: &mut H, _tx: &mut Tx| {
                    s.settings_ui_mut().remote.connection_mode_menu_open = false;
                }),
            },
            m,
            p,
            t,
        );
        row().child(mode_trigger).child(popup)
    } else {
        mode_trigger
    };

    let mut tech_callout = col()
        .key("remote-technical-callout")
        .w_full()
        .radius(RADII.card)
        .fill(if status.error.is_some() { p.status(Tone::Red).surface } else { p.well })
        .padding(12.0)
        .gap(4.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(if status.running {
                    icon(&aiden_icons::lucide::CIRCLE_CHECK, 16.0).color(p.status(Tone::Green).ink)
                } else if status.error.is_some() {
                    icon(&aiden_icons::lucide::TRIANGLE_ALERT, 16.0).color(p.status(Tone::Red).ink)
                } else {
                    icon(&aiden_icons::lucide::NETWORK, 16.0).color(p.text3)
                })
                .child(text(technical_status).font(t.small_strong).color(p.text)),
        );
    if let Some(ref ep) = status.lan_endpoint {
        tech_callout = tech_callout.child(text(format!("Local: {ep}")).font(t.small).color(p.text2).wrap());
    }
    if let Some(ref ep) = status.tailscale_endpoint {
        tech_callout = tech_callout.child(text(format!("Tailscale: {ep}")).font(t.small).color(p.text2).wrap());
    }
    if status.error_code.as_deref() == Some("remote_port_in_use") {
        tech_callout = tech_callout.child(
            row()
                .w_full()
                .items_end()
                .justify_between()
                .gap(12.0)
                .mt(4.0)
                .child(
                    text("Another local Aiden profile is using this saved endpoint. Stop that profile and try again, or explicitly move this profile; Aiden will never move a saved mobile connection silently.")
                        .font(t.small)
                        .color(p.text2)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(
                    Button::new(USE_ANOTHER_PORT_KEY, "Use another port")
                        .size(Size::Small)
                        .variant(Variant::Filled)
                        .disabled(busy.is_some())
                        .on_press(|s: &mut H, _tx: &mut Tx| {
                            let ui = &mut s.settings_ui_mut().remote;
                            ui.move_port_review = true;
                            ui.move_port_dialog.open = true;
                        })
                        .build(p, t),
                ),
        );
    } else if let Some(ref err) = status.error {
        tech_callout = tech_callout.child(text(err.clone()).font(t.small).color(p.text2).wrap());
    }

    let mut connection_rows = col()
        .w_full()
        .child(field(
            "remote-connection-mode-row",
            "Connection method",
            Some("Choose local Wi-Fi, Tailscale, or both."),
            mode_control,
            FieldLayout::Trailing,
            look,
        ))
        .child(field(
            "remote-technical-details-row",
            "Technical details",
            Some(&format!(
                "Private API port {}. Aiden keeps this port stable after a successful start.",
                status.lan_port
            )),
            tech_callout,
            FieldLayout::Vertical,
            look,
        ));

    if transport_allows_tailscale {
        let preview = status.tailscale_route_preview.as_deref().unwrap_or("Preparing the loopback route…");
        let ts_action: Option<El> = match status.tailscale_route_state.as_str() {
            "owned" => Some(
                Button::new(TAILSCALE_ACTION_KEY, "Disconnect")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .icon(&aiden_icons::lucide::NETWORK)
                    .disabled(!status.enabled || busy.is_some())
                    .on_press(move |s: &mut H, _tx: &mut Tx| {
                        let label = local_computer_noun(s.platform());
                        if let Err(err) = s.remote_disconnect_tailscale() {
                            s.toast_error(&friendly_tailscale_error(&err, label), None);
                        }
                    })
                    .build(p, t),
            ),
            "available" => Some(
                Button::new(TAILSCALE_ACTION_KEY, "Connect")
                    .size(Size::Small)
                    .variant(Variant::Accent)
                    .icon(&aiden_icons::lucide::NETWORK)
                    .disabled(!status.enabled || busy.is_some() || !status.tailscale_installed)
                    .on_press(move |s: &mut H, _tx: &mut Tx| {
                        let label = local_computer_noun(s.platform());
                        if let Err(err) = s.remote_connect_tailscale() {
                            s.toast_error(&friendly_tailscale_error(&err, label), None);
                        }
                    })
                    .build(p, t),
            ),
            "other_aiden_stale" => Some(
                Button::new(TAILSCALE_ACTION_KEY, "Review takeover")
                    .size(Size::Small)
                    .variant(Variant::Accent)
                    .icon(&aiden_icons::lucide::TRIANGLE_ALERT)
                    .disabled(!status.enabled || busy.is_some())
                    .on_press(move |s: &mut H, _tx: &mut Tx| {
                        let label = local_computer_noun(s.platform());
                        match s.remote_review_tailscale_takeover() {
                            Ok(review) => {
                                let ui = &mut s.settings_ui_mut().remote;
                                ui.takeover_review = Some(review);
                                ui.takeover_dialog.open = true;
                            }
                            Err(err) => {
                                s.toast_error(&friendly_tailscale_error(&err, label), None);
                            }
                        }
                    })
                    .build(p, t),
            ),
            "reconciliation_required" => Some(
                Button::new(TAILSCALE_ACTION_KEY, "Verify update")
                    .size(Size::Small)
                    .variant(Variant::Accent)
                    .icon(&aiden_icons::lucide::REFRESH_CW)
                    .disabled(!status.enabled || busy.is_some())
                    .on_press(move |s: &mut H, _tx: &mut Tx| {
                        let label = local_computer_noun(s.platform());
                        if let Err(err) = s.remote_reconcile_tailscale() {
                            s.toast_error(&friendly_tailscale_error(&err, label), None);
                        }
                    })
                    .build(p, t),
            ),
            _ => None,
        };
        let mut ts_footer = row().w_full().items_center().justify_between().gap(8.0).mt(12.0).child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(badge(
                    ts_badge,
                    if status.tailscale_connected { BadgeColor::Green } else { BadgeColor::Gray },
                    false,
                    p,
                    t,
                ))
                .child(text(ts_desc).font(t.small).color(p.text2).wrap()),
        );
        if let Some(action_btn) = ts_action {
            ts_footer = ts_footer.child(action_btn);
        }
        let ts_callout = col()
            .w_full()
            .radius(RADII.card)
            .fill(p.well)
            .padding(12.0)
            .child(text(preview).font(t.code).color(p.text2).wrap())
            .child(ts_footer);
        connection_rows = connection_rows.child(field(
            "remote-tailscale-serve-row",
            "Tailscale Serve",
            Some("Aiden inspects the existing Serve configuration first, never enables Funnel, and never resets unrelated routes."),
            ts_callout,
            FieldLayout::Vertical,
            look,
        ));
    }

    let connection_disclosure = settings_disclosure(
        CONNECTION_DISCLOSURE_KEY,
        "Connection",
        Some(&format!("{} · {connection_summary}", connection_mode_label(status.connection_mode))),
        None,
        ui.connection_disclosure_open,
        connection_rows,
        |s: &mut H| {
            let ui = &mut s.settings_ui_mut().remote;
            ui.connection_disclosure_open = !ui.connection_disclosure_open;
        },
        Chrome::Settings,
        p,
        t,
    );

    // 5. Workspace access disclosure
    let mut workspace_rows = col().w_full().child(field(
        "remote-approved-folders-row",
        "Approved folders",
        Some("Paired devices can explore only these roots. Hidden and system folders remain excluded. Roots cannot overlap."),
        row().justify_end().child(
            Button::new(ADD_FOLDER_KEY, "Add folder")
                .size(Size::Small)
                .icon(&aiden_icons::lucide::PLUS)
                .disabled(busy.is_some())
                .on_press(|s: &mut H, tx: &mut Tx| {
                    if s.remote_add_approved_root_dialog(tx) {
                        return;
                    }
                    if let Err(err) = s.remote_add_approved_root() {
                        s.toast_error(&err, None);
                    }
                })
                .build(p, t),
        ),
        FieldLayout::Trailing,
        look,
    ));
    if snapshot.approved_roots.is_empty() {
        workspace_rows = workspace_rows.child(
            col()
                .w_full()
                .padding(16.0)
                .child(text("No folders are approved for remote browsing.").font(t.small).color(p.text2)),
        );
    } else {
        for root in &snapshot.approved_roots {
            let root_id = root.id.clone();
            workspace_rows = workspace_rows.child(
                row()
                    .key(format!("remote-root-{}", root.id))
                    .w_full()
                    .items_center()
                    .gap(12.0)
                    .padding(16.0)
                    .child(icon(&aiden_icons::lucide::FOLDER, 16.0).color(p.text2))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(root.label.clone()).font(t.small_strong).color(p.text).truncate())
                            .child(text(root.folder_path.clone()).font(t.small).color(p.text2).truncate()),
                    )
                    .child(
                        Button::new(format!("remote-remove-root-{}", root.id), "")
                            .aria_label(format!("Remove {}", root.label))
                            .icon(&aiden_icons::lucide::TRASH_2)
                            .icon_only()
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .on_press(move |s: &mut H, _tx: &mut Tx| {
                                let ui = &mut s.settings_ui_mut().remote;
                                ui.remove_root_id = Some(root_id.clone());
                                ui.remove_root_dialog.open = true;
                            })
                            .build(p, t),
                    ),
            );
        }
    }
    let root_summary = if snapshot.approved_roots.is_empty() {
        "No folders approved".to_owned()
    } else {
        let count = snapshot.approved_roots.len();
        format!("{count} approved folder{}", if count == 1 { "" } else { "s" })
    };
    let workspace_disclosure = settings_disclosure(
        WORKSPACE_DISCLOSURE_KEY,
        "Workspace access",
        Some(&root_summary),
        None,
        ui.workspace_disclosure_open,
        workspace_rows,
        |s: &mut H| {
            let ui = &mut s.settings_ui_mut().remote;
            ui.workspace_disclosure_open = !ui.workspace_disclosure_open;
        },
        Chrome::Settings,
        p,
        t,
    );

    let mut root = col()
        .key(REMOTE_PAGE_KEY)
        .w_full()
        .child(phone_setup)
        .child(computer_disclosure)
        .child(mobile_devices)
        .child(connection_disclosure)
        .child(workspace_disclosure);

    let viewport = (host.viewport_width().max(600.0), host.settings_viewport_height());

    // Modal 1: Guided setup review dialog
    if let Some(ref review) = ui.setup_review {
        let review_clone = review.clone();
        let review_desc = if review.transport == RemotePairingTransport::Tailscale {
            "Aiden will turn on phone access, prepare its private connection through Tailscale, and show a one-time code."
                .to_owned()
        } else {
            format!(
                "Aiden will turn on phone access over your local network and show a one-time code. Your phone and {host_label} need to be on the same network."
            )
        };
        let folders_copy = if snapshot.approved_roots.is_empty() {
            "No additional folders approved for browsing.".to_owned()
        } else {
            snapshot.approved_roots.iter().map(|r| r.label.as_str()).collect::<Vec<_>>().join(", ")
        };
        let mut body = col()
            .w_full()
            .gap(12.0)
            .child(
                text(format!(
                    "Paired devices can use the workspaces and capabilities this {host_label} allows. Your AI keys stay on this {host_label}; requests still go to the AI service you choose."
                ))
                .font(t.small)
                .color(p.text2)
                .wrap(),
            )
            .child(
                text("Keep Aiden running. Remove a device’s access here at any time. Closing the code window stops pairing; phone access stays on until you turn it off.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            )
            .child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(text("Review folder browsing access").font(t.small).color(p.text))
                    .child(
                        text(format!(
                            "{folders_copy} Existing permitted workspaces{} stay unchanged.",
                            if bots_enabled { " and Bot access" } else { "" }
                        ))
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                    ),
            );
        if let Some(ref err) = ui.setup_error {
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
                on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| {
                    let ui = &mut s.settings_ui_mut().remote;
                    if ui.busy.is_none() {
                        ui.setup_review = None;
                        ui.setup_review_dialog.open = false;
                    }
                }),
                on_confirm: Box::new(move |s: &mut H, _tx: &mut Tx| {
                    if begin_pairing(s, review_clone.transport, Some(review_clone.clone())) {
                        let ui = &mut s.settings_ui_mut().remote;
                        ui.setup_review = None;
                        ui.setup_review_dialog.open = false;
                    }
                }),
            },
            &ui.setup_review_dialog,
            p,
            t,
        );
        root = root.child(dialog(
            DialogFrame {
                key: SETUP_REVIEW_DIALOG_KEY,
                title: &format!("Connect your phone to this {host_label}?"),
                description: Some(&review_desc),
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport,
            },
            &ui.setup_review_dialog,
            body,
            Some(footer),
            |s: &mut H, _tx: &mut Tx| {
                let ui = &mut s.settings_ui_mut().remote;
                if ui.busy.is_none() {
                    ui.setup_review = None;
                    ui.setup_review_dialog.open = false;
                }
            },
            m,
            p,
            t,
        ));
    }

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
                    close_open_pairing(s);
                }),
                on_confirm: Box::new(move |s: &mut H, _tx: &mut Tx| {
                    let _ = begin_pairing(s, pairing_transport, None);
                }),
            },
            &ui.pairing_dialog,
            p,
            t,
        );
        root = root.child(dialog(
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
            |s: &mut H, _tx: &mut Tx| {
                close_open_pairing(s);
            },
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
        root = root.child(alert_dialog(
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
        root = root.child(alert_dialog(
            AlertFrame {
                key: TAKEOVER_DIALOG_KEY,
                title: "Take over Aiden’s mobile route?",
                description: Some("The previous Aiden target did not answer two bounded health checks. Aiden will replace only /api/aiden/v1, preserve every other Serve handler, and leave Funnel unchanged. Local Network access is unaffected."),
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
        root = root.child(alert_dialog(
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
        root = root.child(alert_dialog(
            AlertFrame {
                key: REMOVE_ROOT_DIALOG_KEY,
                title: "Remove this approved folder?",
                description: Some("Paired devices will no longer be able to explore or add workspaces from this root. Existing Aiden workspaces are unchanged."),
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

    root
}

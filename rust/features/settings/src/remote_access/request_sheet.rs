//! Pairing request approval sheet (`renderer/components/remote-pairing-request-sheet.tsx`) and
//! the "Accept connection requests" settings field
//! (`renderer/components/settings/remote-connection-requests-field.tsx`).

use std::collections::HashSet;

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Variant as ButtonVariant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, dialog};
use aiden_ui::components::settings::FieldLayout;
use rune::{El, Key, KeyEvent, Tx, col, icon, row, text};

use crate::widgets::field;
use crate::{Look, SettingsHost};

/// How long a newly shown request keeps Allow off, so it needs a fresh, deliberate press.
pub const PAIRING_ALLOW_ARM_MS: u64 = 1_000;

/// One pending connection request from another computer (`AidenRemotePairingRequestPrompt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePairingRequestPrompt {
    pub request_id: String,
    pub device_name: String,
    pub device_type: String,
    pub transport: String,
    pub match_code: String,
    pub expires_at: String,
    pub approving: bool,
}

/// Selection returned by [`next_pairing_request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextPairingRequest {
    pub current: Option<RemotePairingRequestPrompt>,
    pub waiting: usize,
    pub busy: bool,
}

/// `formatPairingMatchCode`: six digits shown as two groups of three (`"042917"` -> `"042 917"`).
pub fn format_pairing_match_code(code: &str) -> String {
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_owned()
    }
}

/// Parses an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS(.sss)?Z`) to epoch milliseconds.
pub fn parse_iso_timestamp_ms(iso: &str) -> Option<i64> {
    let s = iso.trim();
    let body = s.strip_suffix('Z').or_else(|| s.strip_suffix('z'))?;
    let (date, time) = body.split_once('T').or_else(|| body.split_once('t'))?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hms, frac_ms) = match time.split_once('.') {
        Some((hms, frac)) => {
            let digits: String = frac.chars().take_while(char::is_ascii_digit).collect();
            if digits.is_empty() || digits.len() != frac.len() {
                return None;
            }
            let padded = format!("{digits:0<3}");
            let ms: i64 = padded[..3].parse().ok()?;
            (hms, ms)
        }
        None => (time, 0),
    };
    let mut t = hms.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next()?.parse().ok()?;
    if t.next().is_some() || !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..60).contains(&second) {
        return None;
    }
    // Howard Hinnant's civil-from-days inverse (exact Gregorian days since 1970-01-01).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let d_u = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d_u - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    Some((((days * 24 + hour) * 60 + minute) * 60 + second) * 1_000 + frac_ms)
}

/// `pairingRequestSecondsLeft`.
pub fn pairing_request_seconds_left(expires_at: &str, now_ms: i64) -> i64 {
    let Some(expires) = parse_iso_timestamp_ms(expires_at) else {
        return 0;
    };
    let diff = expires - now_ms;
    if diff <= 0 { 0 } else { (diff + 999) / 1_000 }
}

/// `nextPairingRequest`.
pub fn next_pairing_request(
    prompts: &[RemotePairingRequestPrompt],
    answered: &HashSet<String>,
    now_ms: i64,
    pending: Option<&str>,
) -> NextPairingRequest {
    let in_flight = pending.and_then(|id| prompts.iter().find(|p| p.request_id == id));
    let live: Vec<&RemotePairingRequestPrompt> = prompts
        .iter()
        .filter(|prompt| {
            in_flight.is_none_or(|f| f.request_id != prompt.request_id)
                && !answered.contains(&prompt.request_id)
                && pairing_request_seconds_left(&prompt.expires_at, now_ms) > 0
        })
        .collect();
    if let Some(in_flight) = in_flight {
        return NextPairingRequest { current: Some(in_flight.clone()), waiting: live.len(), busy: true };
    }
    let current = live.first().copied().cloned();
    let busy = current.as_ref().is_some_and(|c| c.approving);
    NextPairingRequest { current, waiting: live.len().saturating_sub(1), busy }
}

/// Formats seconds as `m:ss`.
pub fn format_countdown(seconds: i64) -> String {
    let clamped = seconds.max(0);
    let minutes = clamped / 60;
    format!("{minutes}:{:02}", clamped % 60)
}

/// The six digits a person compares on both computers: wide and evenly spaced
/// (`font-mono text-heading1 tracking-[0.18em]`), read out one by one.
pub(super) fn match_code_text(key: &str, code: &str, look: &Look) -> El {
    let digits = code.chars().map(String::from).collect::<Vec<_>>().join(" ");
    let font = look.t.heading1;
    text(format_pairing_match_code(code))
        .key(key.to_owned())
        .role("img")
        .label(format!("Match code {digits}"))
        .font(font.mono().tracking(0.18 * font.size))
        .color(look.p.text)
}

/// `PairingRequestSheetBody` (`renderer/components/remote-pairing-request-sheet.tsx:62-106`).
pub fn pairing_request_sheet_body(
    prompt: &RemotePairingRequestPrompt,
    seconds_left: i64,
    waiting: usize,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let source = format!(
        "{} · {}",
        if prompt.device_type == "linux" { "Linux" } else { "Mac" },
        if prompt.transport == "tailscale" { "Tailscale" } else { "Same network" }
    );
    let code_card = col()
        .key("pairing-request-code-card")
        .w_full()
        .items_center()
        .gap(4.0)
        .radius(RADII.control)
        .fill(p.well)
        .px(16.0)
        .py(16.0)
        .child(text("Match code").font(t.small).color(p.text2))
        .child(match_code_text("pairing-request-match-code", &prompt.match_code, look));
    let meta = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(icon(&aiden_icons::lucide::LAPTOP, 16.0).color(p.text2))
        .child(text(source).font(t.small).color(p.text2).grow(1.0).min_w(0.0).wrap())
        .child(
            text(format!("Expires in {}", format_countdown(seconds_left)))
                .key("pairing-request-timer")
                .role("timer")
                .font(t.small)
                .color(p.text2),
        );
    let mut body = col()
        .key("pairing-request-sheet-body")
        .w_full()
        .gap(12.0)
        .child(code_card)
        .child(meta)
        .child(
            text("This device name is supplied by the requester. Allow grants access to your workspaces, chats, Bots and available run controls.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );
    if waiting > 0 {
        let waiting_copy = if waiting == 1 {
            "1 more request is waiting.".to_owned()
        } else {
            format!("{waiting} more requests are waiting.")
        };
        body = body.child(text(waiting_copy).font(t.small).color(p.text2).wrap());
    }
    body
}

/// `AcceptConnectionRequestsField`
/// (`renderer/components/settings/remote-connection-requests-field.tsx`).
pub fn accept_connection_requests_field<S: 'static>(
    accept: bool,
    host_label: &str,
    busy: bool,
    disabled: bool,
    on_change: impl Fn(&mut S, bool) + 'static,
    look: &Look,
) -> El {
    let (p, _t) = (&look.p, &look.t);
    let next = !accept;
    let mut sw = switch(
        "remote-accept-connection-requests",
        "Accept connection requests",
        accept,
        move |s: &mut S| {
            if !disabled {
                on_change(s, next);
            }
        },
        p,
    );
    if disabled {
        sw = sw.disabled(true).opacity(0.45);
    }
    let mut trailing = row().items_center().justify_end().gap(8.0);
    if busy {
        trailing = trailing.child(icon(&aiden_icons::lucide::LOADER_CIRCLE, 16.0).color(p.text2));
    }
    trailing = trailing.child(sw);
    let desc = format!(
        "Other computers can ask to control this {host_label} only while Add device is open. Compare the code and approve each connection you started."
    );
    field(
        "remote-accept-requests-row",
        "Accept connection requests",
        Some(&desc),
        trailing,
        FieldLayout::Trailing,
        look,
    )
}

/// Synchronizes the pairing-request sheet's arming timer and safe Deny-default focus:
/// whenever a new request replaces the one on screen, focus returns to Deny immediately.
pub fn sync_pairing_request_sheet(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let prompts = host.remote_pairing_requests();
    let now = host.remote_now_ms();
    let (answered, pending) = {
        let ui = &host.settings_ui().remote;
        (ui.pairing_request_answered.iter().cloned().collect::<HashSet<_>>(), ui.pairing_request_pending.clone())
    };
    let next = next_pairing_request(&prompts, &answered, now, pending.as_deref());
    let Some(current) = next.current else {
        let ui = &mut host.settings_ui_mut().remote;
        ui.pairing_request_active_id = None;
        ui.pairing_request_dialog.open = false;
        return;
    };
    let mut focus_deny = false;
    {
        let ui = &mut host.settings_ui_mut().remote;
        ui.pairing_request_dialog.open = true;
        if ui.pairing_request_active_id.as_deref() != Some(current.request_id.as_str()) {
            ui.pairing_request_active_id = Some(current.request_id.clone());
            focus_deny = true;
        }
        if !ui.pairing_request_seen.iter().any(|(id, _)| id == &current.request_id) {
            ui.pairing_request_seen.push((current.request_id.clone(), now));
        }
        if let Some((_, first_seen)) = ui.pairing_request_seen.iter().find(|(id, _)| id == &current.request_id)
            && now - *first_seen >= PAIRING_ALLOW_ARM_MS as i64
            && !ui.pairing_request_armed.iter().any(|id| id == &current.request_id)
        {
            ui.pairing_request_armed.push(current.request_id.clone());
        }
    }
    if focus_deny {
        tx.focus(format!("remote-pairing-request-sheet-{}-cancel", current.request_id), false);
    }
}

/// `PairingRequestSheet`: the app-wide approval sheet for connection requests from other
/// computers. Deny is the safe default: it takes focus when the sheet opens, and dismissing the
/// sheet denies the request.
fn respond_pairing_request(s: &mut dyn SettingsHost, tx: &mut Tx, request_id: &str, allow: bool) {
    if let Err(err) = s.remote_respond_pairing_request(request_id, allow) {
        s.toast_error(&err, None);
    }
    let ui = &mut s.settings_ui_mut().remote;
    if !ui.pairing_request_answered.iter().any(|id| id == request_id) {
        ui.pairing_request_answered.push(request_id.to_owned());
    }
    ui.pairing_request_pending = None;
    sync_pairing_request_sheet(s, tx);
}

pub fn pairing_request_overlay<H: SettingsHost + 'static>(s: &H, look: &Look) -> Option<El> {
    let prompts = s.remote_pairing_requests();
    if prompts.is_empty() {
        return None;
    }
    let ui = &s.settings_ui().remote;
    let now = s.remote_now_ms();
    let answered: HashSet<String> = ui.pairing_request_answered.iter().cloned().collect();
    let next = next_pairing_request(&prompts, &answered, now, ui.pairing_request_pending.as_deref());
    let current = next.current?;
    let armed = ui.pairing_request_armed.iter().any(|id| id == &current.request_id);
    let seconds = pairing_request_seconds_left(&current.expires_at, now);
    let body = pairing_request_sheet_body(&current, seconds, next.waiting, look);
    let deny_id = current.request_id.clone();
    let deny_id_key = current.request_id.clone();
    let allow_id = current.request_id.clone();
    let allow_id_key = current.request_id.clone();
    let can_allow = armed && !next.busy;
    let host_noun = crate::remote_access::local_computer_noun(s.platform());
    let sheet_title = format!("{} wants to control this {host_noun}", current.device_name);
    let sheet_words = format!(
        "Allow only if you started this connection and the intended computer shows the same code. It will be able to use Aiden on this {host_noun} until you remove it in Connections settings."
    );
    let footer_key = format!("remote-pairing-request-sheet-{}", current.request_id);
    let dialog_key = format!("remote-pairing-request-dialog-{}", current.request_id);
    let dismiss_blocked = ui.pairing_request_dialog.dismiss_blocked();
    let allow_disabled = !can_allow || ui.pairing_request_dialog.busy;
    let deny_btn = Button::new(format!("{footer_key}-cancel"), "Deny")
        .variant(ButtonVariant::Filled)
        .disabled(dismiss_blocked)
        .on_press(move |s: &mut H, tx: &mut Tx| {
            respond_pairing_request(s, tx, &deny_id, false);
        })
        .build(&look.p, &look.t)
        .on_key(move |s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            if !dismiss_blocked && ev.key == Key::Enter && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl {
                respond_pairing_request(s, tx, &deny_id_key, false);
                return true;
            }
            false
        });
    let allow_btn = Button::new(format!("{footer_key}-confirm"), if next.busy { "Allowing…" } else { "Allow" })
        .variant(ButtonVariant::Accent)
        .disabled(allow_disabled)
        .on_press(move |s: &mut H, tx: &mut Tx| {
            respond_pairing_request(s, tx, &allow_id, true);
        })
        .build(&look.p, &look.t)
        .on_key(move |s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            if !allow_disabled && ev.key == Key::Enter && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl {
                respond_pairing_request(s, tx, &allow_id_key, true);
                return true;
            }
            false
        });
    let footer = row().gap(8.0).child(deny_btn).child(allow_btn);
    Some(dialog(
        DialogFrame {
            key: &dialog_key,
            title: &sheet_title,
            description: Some(&sheet_words),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: (s.viewport_width().max(600.0), s.settings_viewport_height()),
        },
        &ui.pairing_request_dialog,
        body,
        Some(footer),
        |s: &mut H, _tx: &mut Tx| {
            let current = s.remote_pairing_requests().into_iter().find(|prompt| {
                !s.settings_ui().remote.pairing_request_answered.iter().any(|id| id == &prompt.request_id)
            });
            if let Some(prompt) = current {
                if let Err(err) = s.remote_respond_pairing_request(&prompt.request_id, false) {
                    s.toast_error(&err, None);
                }
                let ui = &mut s.settings_ui_mut().remote;
                ui.pairing_request_answered.push(prompt.request_id);
                ui.pairing_request_pending = None;
            }
        },
        &look.m,
        &look.p,
        &look.t,
    ))
}

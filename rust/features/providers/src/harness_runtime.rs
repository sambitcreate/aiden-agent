//! Install, update, and remove an agent-backed provider's managed runtime
//! (`renderer/components/settings/harness-runtime-section.tsx`).
//!
//! Nothing is downloaded until the user chooses Install; the publisher, download
//! size, host, and required free space are stated next to Install beforehand.

use aiden_acp::shared::{
    AcpHarnessInstallPhase, AcpHarnessRuntimeStatus, AcpHarnessRuntimeView, AcpHarnessStatus, format_harness_bytes,
    harness_phase_label, harness_runtime_summary,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::progress;
use rune::{El, LiveRegion, Tx, col, row, text};

use crate::Look;
use crate::host::{ProvidersHost, ProvidersRequest};

/// Element keys for the runtime section and its controls.
// Every action here is an HTML `<button>` in React, which presses on Enter: each opts in with
// `press_on_return` (Rune otherwise sends Return to the window default button).
pub const HARNESS_SECTION_KEY: &str = "harness-runtime-section";
pub const HARNESS_SUMMARY_KEY: &str = "harness-runtime-summary";
pub const HARNESS_DISCLOSURE_KEY: &str = "harness-runtime-disclosure";
pub const HARNESS_LIVE_KEY: &str = "harness-runtime-live";
pub const HARNESS_PROGRESS_KEY: &str = "harness-runtime-progress";
pub const HARNESS_INSTALL_KEY: &str = "harness-runtime-install";
pub const HARNESS_CANCEL_KEY: &str = "harness-runtime-cancel";
pub const HARNESS_REMOVE_KEY: &str = "harness-runtime-remove";
pub const HARNESS_CONFIRM_REMOVE_KEY: &str = "harness-runtime-confirm-remove";
pub const HARNESS_KEEP_KEY: &str = "harness-runtime-keep";
pub const HARNESS_BUSY_REASON_KEY: &str = "harness-runtime-busy-reason";
pub const HARNESS_LOAD_ERROR_KEY: &str = "harness-runtime-load-error";
pub const HARNESS_RETRY_STATUS_KEY: &str = "harness-runtime-retry-status";
pub const HARNESS_CHECKING_KEY: &str = "harness-runtime-checking";

/// Visually hidden, still announced by screen readers (`sr-only`).
fn sr_only(e: El) -> El {
    e.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}

/// Who ships the runtime, where it comes from and how big it is, before Install
/// (`installDisclosure`).
pub fn install_disclosure(label: &str, publisher: Option<&str>, runtime: &AcpHarnessRuntimeView) -> String {
    let owner = match publisher.filter(|p| !p.is_empty()) {
        Some(pub_name) => format!("{pub_name}'s own agent runtime"),
        None => "its own agent runtime".to_owned(),
    };
    let size = match runtime.download_bytes.filter(|b| *b > 0) {
        Some(bytes) => format!(" {}", format_harness_bytes(bytes)),
        None => " it".to_owned(),
    };
    let source = match runtime.download_host.as_deref().filter(|h| !h.is_empty()) {
        Some(host) => format!(" from {host}"),
        None => String::new(),
    };
    let space = match runtime.required_bytes.filter(|b| *b > 0) {
        Some(bytes) => format!(" and needs about {} free", format_harness_bytes(bytes)),
        None => String::new(),
    };
    format!(
        "{label} runs on {owner}. Installing downloads{size}{source}{space}. Nothing is downloaded until you choose Install."
    )
}

fn download_percent(runtime: &AcpHarnessRuntimeView) -> Option<u32> {
    if runtime.status != AcpHarnessRuntimeStatus::Installing
        || runtime.phase != Some(AcpHarnessInstallPhase::Downloading)
    {
        return None;
    }
    let total = runtime.total_bytes.filter(|t| *t > 0)?;
    let received = runtime.received_bytes.unwrap_or(0);
    let pct = ((received as f64 / total as f64) * 100.0).floor() as u32;
    Some(pct.min(100))
}

/// Where focus belongs once the control the user was on unmounts (`RuntimeFocusTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeFocusTarget {
    Keep,
    Cancel,
    Install,
    Remove,
    Section,
}

impl RuntimeFocusTarget {
    /// Element key for this focus target.
    pub fn key(self) -> &'static str {
        match self {
            Self::Keep => HARNESS_KEEP_KEY,
            Self::Cancel => HARNESS_CANCEL_KEY,
            Self::Install => HARNESS_INSTALL_KEY,
            Self::Remove => HARNESS_REMOVE_KEY,
            Self::Section => HARNESS_SECTION_KEY,
        }
    }
}

/// `runtimeFocusTarget(runtime, confirmRemove)`.
pub fn runtime_focus_target(runtime: &AcpHarnessRuntimeView, confirm_remove: bool) -> RuntimeFocusTarget {
    match runtime.status {
        AcpHarnessRuntimeStatus::Installing => RuntimeFocusTarget::Cancel,
        AcpHarnessRuntimeStatus::NotInstalled
        | AcpHarnessRuntimeStatus::Failed
        | AcpHarnessRuntimeStatus::UpdateAvailable => RuntimeFocusTarget::Install,
        AcpHarnessRuntimeStatus::Installed => {
            if confirm_remove {
                RuntimeFocusTarget::Keep
            } else {
                RuntimeFocusTarget::Remove
            }
        }
        AcpHarnessRuntimeStatus::Unsupported => RuntimeFocusTarget::Section,
    }
}

/// UI state owned by `HarnessRuntimeSection` inside `BuiltinSetupUi`.
#[derive(Debug, Clone, Default)]
pub struct HarnessRuntimeUi {
    pub status: Option<AcpHarnessStatus>,
    pub load_error: Option<String>,
    pub acting: bool,
    pub confirm_remove: bool,
    pub focused_inside: bool,
    pub last_focus_status: Option<AcpHarnessRuntimeStatus>,
}

/// Moves focus to the replacement action when the active control unmounts or
/// confirmation opens, mirroring `HarnessRuntimeSection`'s `useLayoutEffect`.
pub fn sync_harness_focus(ui: &mut HarnessRuntimeUi, opened_confirm: bool, tx: &mut Tx) {
    let Some(status) = &ui.status else {
        return;
    };
    let status_changed = ui.last_focus_status != Some(status.runtime.status);
    ui.last_focus_status = Some(status.runtime.status);
    if !opened_confirm && (!ui.focused_inside || !status_changed) {
        return;
    }
    let target = runtime_focus_target(&status.runtime, ui.confirm_remove);
    let disabled = match target {
        RuntimeFocusTarget::Install => ui.acting,
        RuntimeFocusTarget::Remove => status.busy || ui.acting,
        _ => false,
    };
    let key = if disabled { HARNESS_SECTION_KEY } else { target.key() };
    tx.focus(key, true);
}

/// Delivers an asynchronous harness runtime status push (`providers:harness:changed`)
/// to the open built-in setup dialog, preserving keyboard focus across action swaps.
pub fn deliver_harness_status<H: ProvidersHost>(s: &mut H, next: AcpHarnessStatus, tx: &mut Tx) {
    let Some(d) = s.providers_ui_mut().builtin.as_mut() else {
        return;
    };
    if d.provider.id != next.provider_id {
        return;
    }
    let prev_status = d.harness.status.as_ref().map(|st| st.runtime.status);
    if next.runtime.status != AcpHarnessRuntimeStatus::Installed {
        d.harness.confirm_remove = false;
    }
    if prev_status == Some(AcpHarnessRuntimeStatus::Installing)
        && next.runtime.status != AcpHarnessRuntimeStatus::Installing
    {
        d.harness.acting = false;
    }
    d.harness.load_error = None;
    d.harness.status = Some(next);
    sync_harness_focus(&mut d.harness, false, tx);
}

/// Delivers a status-read failure while no status is known.
pub fn deliver_harness_load_error<H: ProvidersHost>(s: &mut H, provider_id: &str, error: String) {
    let Some(d) = s.providers_ui_mut().builtin.as_mut() else {
        return;
    };
    if d.provider.id != provider_id {
        return;
    }
    if d.harness.status.is_none() {
        d.harness.load_error = Some(error);
    }
}

/// Handles Escape when the inline remove confirmation is active: backs out to
/// "Remove runtime" without closing the parent dialog.
pub fn handle_harness_escape<H: ProvidersHost>(s: &mut H, tx: &mut Tx) -> bool {
    let Some(d) = s.providers_ui_mut().builtin.as_mut() else {
        return false;
    };
    if !d.harness.confirm_remove {
        return false;
    }
    d.harness.confirm_remove = false;
    d.harness.focused_inside = true;
    tx.focus(HARNESS_REMOVE_KEY, true);
    true
}

fn mark_focused<H: ProvidersHost>(s: &mut H, on: bool) {
    if let Some(d) = s.providers_ui_mut().builtin.as_mut()
        && on
    {
        d.harness.focused_inside = true;
    }
}

/// Renders `HarnessRuntimeSection` inside `BuiltinProviderEditor` (or standalone in tests).
pub fn harness_runtime_section<H: ProvidersHost + 'static>(
    provider_id: &str,
    label: &str,
    ui: &HarnessRuntimeUi,
    can_retry_load: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let group_label = format!("{label} runtime");

    if ui.status.is_none()
        && let Some(err) = ui.load_error.as_deref()
    {
        let mut group = col()
            .key(HARNESS_SECTION_KEY)
            .role("group")
            .label(group_label)
            .gap(8.0)
            .items_start()
            .child(text("Runtime").font(t.small_strong).color(p.text))
            .child(
                text(format!("Couldn't check the {label} runtime. {err}"))
                    .key(HARNESS_LOAD_ERROR_KEY)
                    .role("alert")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            );
        if can_retry_load {
            let pid = provider_id.to_owned();
            group = group.child(
                Button::new(HARNESS_RETRY_STATUS_KEY, "Try again")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .icon(&aiden_icons::lucide::REFRESH_CW)
                    .on_press(move |s: &mut H, _| {
                        if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                            d.harness.load_error = None;
                        }
                        let _ = s.request(ProvidersRequest::HarnessStatus { provider_id: pid.clone() });
                    })
                    .build(p, t)
                    .press_on_return(),
            );
        }
        return group;
    }

    let Some(status) = &ui.status else {
        return text(format!("Checking the {label} runtime…"))
            .key(HARNESS_CHECKING_KEY)
            .font(t.small)
            .color(p.text3)
            .live_region(LiveRegion::Polite);
    };

    let runtime = &status.runtime;
    let summary = harness_runtime_summary(runtime);
    let live_announcement = if runtime.status == AcpHarnessRuntimeStatus::Installing {
        format!("{label}: {}", harness_phase_label(runtime.phase))
    } else {
        summary.clone()
    };
    let can_install = matches!(
        runtime.status,
        AcpHarnessRuntimeStatus::NotInstalled
            | AcpHarnessRuntimeStatus::Failed
            | AcpHarnessRuntimeStatus::UpdateAvailable
    );
    let pct = download_percent(runtime);

    let mut section = col()
        .key(HARNESS_SECTION_KEY)
        .role("group")
        .label(group_label)
        .focusable(true)
        .gap(8.0)
        .items_start()
        .on_focus_change(|s: &mut H, on, _| mark_focused(s, on))
        .on_key(|s: &mut H, ev, tx| if ev.key == rune::Key::Escape { handle_harness_escape(s, tx) } else { false })
        .child(text("Runtime").font(t.small_strong).color(p.text))
        .child(text(summary).key(HARNESS_SUMMARY_KEY).font(t.small).color(p.text2).wrap())
        .child(sr_only(text(live_announcement).key(HARNESS_LIVE_KEY).role("status").live_region(LiveRegion::Polite)));

    if can_install {
        section = section.child(
            text(install_disclosure(label, status.publisher.as_deref(), runtime))
                .key(HARNESS_DISCLOSURE_KEY)
                .font(t.small)
                .color(p.text3)
                .wrap(),
        );
    }

    if runtime.status == AcpHarnessRuntimeStatus::Installing {
        let mut installing_col = col().w_full().gap(8.0).items_start();
        if let Some(value) = pct {
            installing_col = installing_col.child(
                progress(HARNESS_PROGRESS_KEY, &format!("{label} installation progress"), Some(f64::from(value)), p)
                    .max_w(256.0),
            );
        }
        let pid = provider_id.to_owned();
        let cancel_btn = Button::new(HARNESS_CANCEL_KEY, "Cancel installation")
            .size(Size::Small)
            .variant(Variant::Muted)
            .on_press(move |s: &mut H, _| {
                if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                    d.harness.focused_inside = true;
                }
                let _ = s.request(ProvidersRequest::HarnessCancelInstall { provider_id: pid.clone() });
            })
            .build(p, t)
            .press_on_return()
            .on_focus_change(|s: &mut H, on, _| mark_focused(s, on));
        section = section.child(installing_col.child(cancel_btn));
    }

    if can_install {
        let install_label = match runtime.status {
            AcpHarnessRuntimeStatus::UpdateAvailable => format!("Update {label}"),
            AcpHarnessRuntimeStatus::Failed => "Retry installation".to_owned(),
            _ => format!("Install {label}"),
        };
        let pid = provider_id.to_owned();
        let icon_glyph = if ui.acting { &aiden_icons::lucide::LOADER_CIRCLE } else { &aiden_icons::lucide::DOWNLOAD };
        let install_btn = Button::new(HARNESS_INSTALL_KEY, install_label)
            .size(Size::Small)
            .variant(Variant::Accent)
            .icon(icon_glyph)
            .disabled(ui.acting)
            .on_press(move |s: &mut H, _| {
                if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                    if d.harness.acting {
                        return;
                    }
                    d.harness.focused_inside = true;
                    d.harness.acting = true;
                }
                let _ = s.request(ProvidersRequest::HarnessInstall { provider_id: pid.clone() });
            })
            .build(p, t)
            .press_on_return()
            .on_focus_change(|s: &mut H, on, _| mark_focused(s, on));
        section = section.child(install_btn);
    }

    if runtime.status == AcpHarnessRuntimeStatus::Installed {
        if ui.confirm_remove {
            let pid = provider_id.to_owned();
            let remove_confirm = Button::new(HARNESS_CONFIRM_REMOVE_KEY, "Remove")
                .size(Size::Small)
                .variant(Variant::Destructive)
                .disabled(ui.acting)
                .on_press(move |s: &mut H, _| {
                    if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                        if d.harness.acting {
                            return;
                        }
                        d.harness.focused_inside = true;
                        d.harness.acting = true;
                    }
                    let _ = s.request(ProvidersRequest::HarnessRemove { provider_id: pid.clone() });
                })
                .build(p, t)
                .press_on_return()
                .on_focus_change(|s: &mut H, on, _| mark_focused(s, on));
            let keep_btn = Button::new(HARNESS_KEEP_KEY, "Keep")
                .size(Size::Small)
                .variant(Variant::Muted)
                .on_press(|s: &mut H, tx| {
                    if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                        d.harness.confirm_remove = false;
                        d.harness.focused_inside = true;
                        tx.focus(HARNESS_REMOVE_KEY, true);
                    }
                })
                .build(p, t)
                .press_on_return()
                .on_focus_change(|s: &mut H, on, _| mark_focused(s, on));
            section = section.child(
                row()
                    .items_center()
                    .gap(8.0)
                    .child(
                        text("Remove the downloaded runtime? Your sign-in and chats are kept.")
                            .font(t.small)
                            .color(p.text2)
                            .grow(1.0)
                            .w(0.0)
                            .min_w(0.0)
                            .wrap(),
                    )
                    .child(remove_confirm)
                    .child(keep_btn),
            );
        } else {
            let busy_reason = format!("Stop running {label} chats first.");
            let mut remove_btn = Button::new(HARNESS_REMOVE_KEY, "Remove runtime")
                .size(Size::Small)
                .variant(Variant::Muted)
                .icon(&aiden_icons::lucide::TRASH_2)
                .disabled(status.busy || ui.acting)
                .on_press(|s: &mut H, tx| {
                    if let Some(d) = s.providers_ui_mut().builtin.as_mut() {
                        d.harness.confirm_remove = true;
                        d.harness.focused_inside = true;
                        sync_harness_focus(&mut d.harness, true, tx);
                    }
                })
                .build(p, t)
                .press_on_return()
                .on_focus_change(|s: &mut H, on, _| mark_focused(s, on));
            if status.busy {
                remove_btn = remove_btn.description(busy_reason.clone());
            }
            let mut controls = row().items_center().gap(8.0).child(remove_btn);
            if status.busy {
                controls = controls.child(text(busy_reason).key(HARNESS_BUSY_REASON_KEY).font(t.small).color(p.text3));
            }
            section = section.child(controls);
        }
    }

    section
}

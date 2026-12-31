//! Settings → Subagents → Watchdog & Verification (`subagent-watchdog-settings.tsx`).
//!
//! Extracted from [`crate::subagents`] to keep each module focused and within file-size hygiene.

use std::rc::Rc;

use aiden_json::Value;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer_explained,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, SettingsDisclosureExtras, settings_disclosure_with};
use aiden_ui::components::text::{BadgeColor, badge, callout, empty_state};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, row, text, text_input};

use crate::Look;
use crate::host::SettingsHost;
use crate::save_banner::save_banner;
use crate::subagents::{
    AgentApprovalStatus, ApproveWatchdogRequest, FieldSave, INHERIT, RevokeWatchdogRequest, WATCHDOG_SAVES,
    WatchdogGuidanceItem, code_well, commit_watchdog, current_subagent_watchdog, effort_options, error_message,
    host_viewport, mid_run_interval_access, model_options, parse_leading_int, saved_mid_run_interval, subagent_select,
};
use crate::widgets::{disclosure_description, field, field_with_hint, info_hint, settings_group};

/// The workspace guidance fold (`SettingsDisclosure title="Workspace WATCHDOG.md guidance"`).
pub const GUIDANCE_KEY: &str = "watchdog-guidance";

/// `guidanceCounts`: how many files are approved, waiting, changed on disk and invalid.
#[derive(Clone, Copy, Default)]
struct GuidanceCounts {
    approved: usize,
    waiting: usize,
    changed: usize,
    invalid: usize,
}

impl GuidanceCounts {
    fn of(items: &[WatchdogGuidanceItem]) -> Self {
        let mut counts = Self::default();
        for item in items {
            match item.status {
                AgentApprovalStatus::Approved => counts.approved += 1,
                AgentApprovalStatus::WaitingForApproval => counts.waiting += 1,
                AgentApprovalStatus::Changed => counts.changed += 1,
                AgentApprovalStatus::Invalid => counts.invalid += 1,
            }
        }
        counts
    }

    fn attention(self) -> usize {
        self.waiting + self.changed + self.invalid
    }

    /// `guidanceSummary`.
    fn summary(self) -> String {
        if self.approved + self.attention() == 0 {
            return "No workspace files found".to_owned();
        }
        let mut parts = Vec::new();
        if self.approved > 0 {
            parts.push(format!("{} approved", self.approved));
        }
        match self.waiting {
            0 => {}
            1 => parts.push("1 needs approval".to_owned()),
            n => parts.push(format!("{n} need approval")),
        }
        if self.changed > 0 {
            parts.push(format!("{} changed on disk", self.changed));
        }
        if self.invalid > 0 {
            parts.push(format!("{} invalid", self.invalid));
        }
        parts.join(" · ")
    }

    /// `guidanceBadge`: named after the one file that needs attention, else their count.
    fn badge(self) -> Option<(String, BadgeColor)> {
        let color = if self.invalid > 0 { BadgeColor::Red } else { BadgeColor::Warning };
        let label = match self.attention() {
            0 => return None,
            1 if self.changed == 1 => "Changed on disk".to_owned(),
            1 if self.invalid == 1 => "Invalid".to_owned(),
            1 => "Needs approval".to_owned(),
            n => format!("{n} need review"),
        };
        Some((label, color))
    }
}

/// `WatchdogGuidanceRow`.
fn guidance_row<H: SettingsHost + 'static>(item: &WatchdogGuidanceItem, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let (b_color, b_label) = match item.status {
        AgentApprovalStatus::Approved => (BadgeColor::Green, "Approved"),
        AgentApprovalStatus::WaitingForApproval => (BadgeColor::Warning, "Needs approval"),
        AgentApprovalStatus::Changed => (BadgeColor::Warning, "Changed on disk"),
        AgentApprovalStatus::Invalid => (BadgeColor::Red, "Invalid"),
    };
    let mut controls = row().items_center().gap(8.0).child(badge(b_label, b_color, false, p, t));
    if item.status == AgentApprovalStatus::Approved {
        let req = RevokeWatchdogRequest {
            workspace_id: item.workspace_id.clone(),
            relative_path: item.relative_path.clone(),
            digest: item.digest.clone(),
        };
        let ws_name = item.workspace_name.clone();
        let rel = item.relative_path.clone();
        controls = controls.child(
            Button::new(format!("watchdog-revoke-{}", item.id), "Revoke")
                .aria_label(format!("Revoke {} for {}", item.relative_path, item.workspace_name))
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |h: &mut H, _tx: &mut Tx| match h.subagent_watchdog_revoke(req.clone()) {
                    Ok(()) => h.toast_success(&format!("Revoked {rel} for {ws_name}."), None),
                    Err(err) => h.toast_error(&error_message(&err, "Could not revoke WATCHDOG.md."), None),
                })
                .build(p, t),
        );
    } else if item.status != AgentApprovalStatus::Invalid && item.digest.is_some() {
        let review_id = item.id.clone();
        let changed = item.status == AgentApprovalStatus::Changed;
        let btn_label = if changed { "Review update" } else { "Inspect & approve" };
        let named = if changed { "Review update for" } else { btn_label };
        controls = controls.child(
            Button::new(format!("watchdog-inspect-{}", item.id), btn_label)
                .aria_label(format!("{named} {} for {}", item.relative_path, item.workspace_name))
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(move |h: &mut H, _tx: &mut Tx| {
                    h.settings_ui_mut().subagents.reviewing_watchdog_id = Some(review_id.clone());
                })
                .build(p, t),
        );
    }
    field(
        &format!("watchdog-guidance-{}", item.id),
        &format!("{} · {}", item.workspace_name, item.relative_path),
        Some(item.error.as_deref().unwrap_or(match item.status {
            AgentApprovalStatus::Approved => "Digest verified. Injected into watchdog reviews for this workspace.",
            AgentApprovalStatus::Changed => {
                "File changed since approval. Ignored until you approve the updated digest."
            }
            AgentApprovalStatus::Invalid => "Invalid WATCHDOG.md. Ignored by watchdog runs until the file is fixed.",
            AgentApprovalStatus::WaitingForApproval => {
                "Ignored by watchdog runs until you inspect and approve its exact SHA-256 digest."
            }
        })),
        controls,
        FieldLayout::Trailing,
        look,
    )
}

/// The guidance group opens by itself while the watchdog is on or a file needs a look.
fn opens_guidance(watchdog_enabled: bool, counts: GuidanceCounts) -> bool {
    watchdog_enabled || counts.attention() > 0
}

pub(crate) fn guidance_opens(host: &dyn SettingsHost) -> bool {
    let enabled = current_subagent_watchdog(host).get("enabled").and_then(Value::as_bool) == Some(true);
    opens_guidance(enabled, GuidanceCounts::of(&host.subagent_watchdog_guidance_list().items))
}

/// Tab 3: Settings → Subagents → Watchdog & Verification.
pub fn watchdog_page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let ui = &host.settings_ui().subagents;
    let current = current_subagent_watchdog(host);
    let guidance = host.subagent_watchdog_guidance_list();

    let lsp_prepass = current.get("lspPrepass").and_then(Value::as_bool) != Some(false);
    let watchdog_enabled = current.get("enabled").and_then(Value::as_bool) == Some(true);
    let cadence =
        if current.get("cadence").and_then(Value::as_str) == Some("mid_run") { "mid_run" } else { "boundary" };
    let fail_closed = current.get("failClosedOnError").and_then(Value::as_bool) == Some(true);

    let mut page = col().key("subagent-watchdog-page").w_full().children(save_banner(host, WATCHDOG_SAVES, 28.0, look));
    if !guidance.enabled {
        page = page.child(callout(
            "Subagent watchdog is disabled by environment configuration (AIDEN_SUBAGENT_WATCHDOG_ENABLED=0). Your preferences stay saved and apply once re-enabled.",
            None,
            Some(Tone::Warning),
            p,
            t,
        )
        .mb(28.0));
    }
    if let Some(err) = &guidance.trust_store_error {
        page = page.child(callout(
            format!("Watchdog guidance trust store could not be read: {err}. Project WATCHDOG.md files are blocked until repaired."),
            None,
            Some(Tone::Red),
            p,
            t,
        )
        .mb(28.0));
    }

    // 1. Deterministic verification
    let deterministic_hint = info_hint(
        host,
        "watchdog-deterministic-hint",
        "deterministic verification",
        "Runs locally with zero model calls before subagent acceptance.",
        look,
    );
    page = page.child(settings_group(
        "watchdog-deterministic",
        "Deterministic verification",
        Some(deterministic_hint),
        vec![field(
            "watchdog-lsp-prepass",
            "Workspace LSP pre-pass",
            Some("Checks TypeScript and JavaScript edits with the local language server in Full-permission chats, blocking new errors."),
            switch(
                "watchdog-lsp-switch",
                "Workspace LSP pre-pass",
                lsp_prepass,
                move |h: &mut H| {
                    let checked = !lsp_prepass;
                    let mut next = current_subagent_watchdog(h);
                    next.insert("lspPrepass", Value::Bool(checked));
                    let save = FieldSave {
                        field: "lspPrepass",
                        summary: if checked { "Workspace LSP pre-pass enabled." } else { "Workspace LSP pre-pass disabled." },
                        failure: "Could not save Workspace LSP pre-pass.",
                    };
                    commit_watchdog(h, &next, save);
                },
                p,
            ),
            FieldLayout::Trailing,
            look,
        )],
        look,
    ));

    // 2. Second-model subagent watchdog
    let mut wd_rows = vec![field(
        "watchdog-enable",
        "Enable second-model watchdog",
        Some("Off by default. Runs a bounded review of workspace subagent edits without bypassing approvals."),
        switch(
            "watchdog-enable-switch",
            "Enable second-model watchdog",
            watchdog_enabled,
            move |h: &mut H| {
                let checked = !watchdog_enabled;
                let mut next = current_subagent_watchdog(h);
                next.insert("enabled", Value::Bool(checked));
                let save = FieldSave {
                    field: "enabled",
                    summary: if checked { "Subagent watchdog enabled." } else { "Subagent watchdog disabled." },
                    failure: "Could not save second-model watchdog.",
                };
                commit_watchdog(h, &next, save);
            },
            p,
        ),
        FieldLayout::Trailing,
        look,
    )];

    // Gate model, effort, cadence, and fail-closed controls behind `watchdog_enabled` (#1131);
    // stored preferences stay intact in settings JSON while disabled.
    if watchdog_enabled {
        let watchdog_choices: Vec<(String, String, String)> = host
            .approval_model_choices()
            .into_iter()
            .filter(|(pid, _, _)| !aiden_subagents::eligibility::is_acp_harness_provider(pid))
            .collect();
        let saved_model = current.get("model").and_then(Value::as_str).map(str::to_owned);
        let saved_effort = current.get("effort").and_then(Value::as_str).map(str::to_owned);
        wd_rows.push(field(
            "watchdog-model",
            "Watchdog model",
            Some("Local connected non-ACP model used for watchdog reviews."),
            subagent_select(
                host,
                "watchdog-model-select",
                "Watchdog model",
                saved_model.as_deref().unwrap_or(INHERIT),
                model_options(&watchdog_choices, (INHERIT, "Inherit subagent model"), saved_model.as_deref()),
                240.0,
                Rc::new(|h: &mut H, value: &str| {
                    let mut next = current_subagent_watchdog(h);
                    if value == INHERIT {
                        next.remove("model");
                    } else {
                        next.insert("model", Value::from(value));
                    }
                    let save = FieldSave {
                        field: "model",
                        summary: "Watchdog model updated.",
                        failure: "Could not save watchdog model.",
                    };
                    commit_watchdog(h, &next, save);
                }),
                look,
            ),
            FieldLayout::Trailing,
            look,
        ));
        wd_rows.push(field(
            "watchdog-effort",
            "Watchdog reasoning effort",
            Some("Optional reasoning effort override for watchdog checks."),
            subagent_select(
                host,
                "watchdog-effort-select",
                "Watchdog reasoning effort",
                saved_effort.as_deref().unwrap_or(INHERIT),
                effort_options(),
                176.0,
                Rc::new(|h: &mut H, value: &str| {
                    let mut next = current_subagent_watchdog(h);
                    if value == INHERIT {
                        next.remove("effort");
                    } else {
                        next.insert("effort", Value::from(value));
                    }
                    let save = FieldSave {
                        field: "effort",
                        summary: "Watchdog effort updated.",
                        failure: "Could not save watchdog reasoning effort.",
                    };
                    commit_watchdog(h, &next, save);
                }),
                look,
            ),
            FieldLayout::Trailing,
            look,
        ));

        wd_rows.push(
            col()
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(8.0)
                .child(text("Review cadence").font(t.small_strong).color(p.text))
                .child(text("Choose when the watchdog reviews subagent work.").font(t.small).color(p.text2).wrap())
                .child(crate::approvals::choice_cards(
                    ("watchdog-cadence", "Review cadence"),
                    &[
                        (
                            "boundary",
                            "Completion boundary only",
                            "Reviews once after a subagent finishes with repository changes.",
                        ),
                        (
                            "mid_run",
                            "Mid-run and completion",
                            "Checks periodically after committed edits or shell calls and halts after 2 consecutive blockers.",
                        ),
                    ],
                    if cadence == "mid_run" { "mid_run" } else { "boundary" },
                    |h: &mut H, value: &str| {
                        let mut next = current_subagent_watchdog(h);
                        next.insert("cadence", Value::from(value));
                        let summary = if value == "mid_run" {
                            "Watchdog cadence set to mid-run and completion."
                        } else {
                            "Watchdog cadence set to completion boundary only."
                        };
                        let save = FieldSave {
                            field: "cadence",
                            summary,
                            failure: "Could not save review cadence.",
                        };
                        commit_watchdog(h, &next, save);
                    },
                    look,
                )),
        );

        if cadence == "mid_run" {
            let interval_draft = if ui.mid_run_interval_dirty {
                ui.mid_run_interval_input.clone()
            } else {
                TextEdit::new(saved_mid_run_interval(&current).to_string())
            };
            let commit_interval = |h: &mut H| {
                if !h.settings_ui().subagents.mid_run_interval_dirty {
                    return;
                }
                let raw = h.settings_ui().subagents.mid_run_interval_input.text.trim().to_owned();
                let saved = saved_mid_run_interval(&current_subagent_watchdog(h));
                let parsed = parse_leading_int(&raw).filter(|n| (1..=64).contains(n));
                let Some(parsed) = parsed else {
                    let ui = &mut h.settings_ui_mut().subagents;
                    ui.mid_run_interval_dirty = false;
                    ui.mid_run_interval_error = Some("Mid-run tool-call interval must be a whole number from 1 to 64.");
                    return;
                };
                if parsed == saved {
                    let ui = &mut h.settings_ui_mut().subagents;
                    ui.mid_run_interval_dirty = false;
                    return;
                }
                let mut next = current_subagent_watchdog(h);
                next.insert("midRunEveryToolCalls", Value::from(parsed));
                let save = FieldSave {
                    field: "midRunEveryToolCalls",
                    summary: &format!("Watchdog mid-run cadence updated to every {parsed} committed tool calls."),
                    failure: "Could not save mid-run tool-call interval.",
                };
                commit_watchdog(h, &next, save);
            };
            let input = text_input(&interval_draft, t.small)
                .on_edit(mid_run_interval_access::<H>)
                .key("watchdog-mid-run-interval-input")
                .label("Mid-run interval")
                .single_line()
                .color(p.text)
                .px(10.0)
                .py(6.0)
                .w(96.0)
                .radius(RADII.control)
                .fill(p.control)
                .on_submit(move |h: &mut H, _tx: &mut Tx| {
                    commit_interval(h);
                })
                .on_focus_change(move |h: &mut H, focused: bool, _tx: &mut Tx| {
                    if !focused {
                        commit_interval(h);
                    }
                })
                .invalid(ui.mid_run_interval_error.is_some());
            let mut control = col().items_end().gap(4.0).child(input);
            if let Some(error) = ui.mid_run_interval_error {
                control = control.child(text(error).font(t.small).color(p.status(Tone::Red).ink));
            }
            wd_rows.push(field(
                "watchdog-mid-run-interval",
                "Mid-run interval (committed tool calls)",
                Some("Check after every N committed file writes or shell calls (1–64, default 8)."),
                control,
                FieldLayout::Trailing,
                look,
            ));
        }

        let fail_closed_hint = info_hint(
            host,
            "watchdog-fail-closed-hint",
            "fail-closed behavior",
            "Blocks subagent acceptance when the watchdog provider times out or fails; deterministic LSP and acceptance checks still run.",
            look,
        );
        wd_rows.push(field_with_hint(
            "watchdog-fail-closed",
            "Fail closed if watchdog is unavailable",
            Some("Off by default. Reject subagent acceptance until the watchdog responds instead of falling back."),
            Some(fail_closed_hint),
            switch(
                "watchdog-fail-closed-switch",
                "Fail closed if watchdog is unavailable",
                fail_closed,
                move |h: &mut H| {
                    let checked = !fail_closed;
                    let mut next = current_subagent_watchdog(h);
                    next.insert("failClosedOnError", Value::Bool(checked));
                    let save = FieldSave {
                        field: "failClosedOnError",
                        summary: if checked {
                            "Watchdog will fail closed on provider outages."
                        } else {
                            "Watchdog will fall back to deterministic checks on provider outages."
                        },
                        failure: "Could not save fail-closed setting.",
                    };
                    commit_watchdog(h, &next, save);
                },
                p,
            ),
            FieldLayout::Trailing,
            look,
        ));
    }

    let second_model_hint = info_hint(
        host,
        "watchdog-second-model-hint",
        "second-model watchdog",
        "Isolated tool-free review (30 s cap, up to 4 per run) for workspace subagents only, never Bots or nested subagents.",
        look,
    );
    page = page.child(settings_group(
        "watchdog-second-model",
        "Second-model subagent watchdog",
        Some(second_model_hint),
        wd_rows,
        look,
    ));

    // 3. Workspace WATCHDOG.md guidance: files needing review in the fold, approved ones below it.
    let counts = GuidanceCounts::of(&guidance.items);
    let (approved, review): (Vec<_>, Vec<_>) =
        guidance.items.iter().partition(|item| item.status == AgentApprovalStatus::Approved);
    let guidance_body = if guidance.items.is_empty() {
        col().w_full().child(empty_state(
            "No workspace WATCHDOG.md files found",
            Some(
                "Add .aiden/WATCHDOG.md in a workspace for project rules. Each file needs digest approval before use."
                    .to_owned(),
            ),
            None,
            false,
            p,
            t,
        ))
    } else if review.is_empty() {
        col()
            .w_full()
            .px(16.0)
            .py(12.0)
            .child(text("All workspace WATCHDOG.md files are approved.").font(t.small).color(p.text2).wrap())
    } else {
        col().w_full().children(review.into_iter().map(|item| guidance_row::<H>(item, look)))
    };
    let digest_hint = info_hint(
        host,
        "watchdog-digest-hint",
        "WATCHDOG.md digest approval",
        "Approval pins this exact SHA-256 digest in your profile trust store; any edit on disk invalidates it until you review it again.",
        look,
    );
    let guidance_summary = counts.summary();
    let guidance_badge = counts.badge();
    let default_open = opens_guidance(watchdog_enabled, counts);
    page = page.child(settings_disclosure_with(
        GUIDANCE_KEY,
        "Workspace WATCHDOG.md guidance",
        Some(&guidance_summary),
        guidance_badge.as_ref().map(|(label, color)| (label.as_str(), *color)),
        SettingsDisclosureExtras {
            description: Some(disclosure_description(
                "Optional repository checklist per workspace (.aiden/WATCHDOG.md or WATCHDOG.md, up to 16 KiB). Files stay ignored until you inspect and approve their exact SHA-256 digest.",
                Some(digest_hint),
                look,
            )),
            ..SettingsDisclosureExtras::default()
        },
        ui.guidance_fold.is_open(default_open, false),
        guidance_body,
        move |h: &mut H| {
            h.settings_ui_mut().subagents.guidance_fold.toggle(default_open, false);
        },
        Chrome::Settings,
        p,
        t,
    ));
    if !approved.is_empty() {
        page = page.child(settings_group(
            "watchdog-approved-guidance",
            "Approved WATCHDOG.md guidance",
            None,
            approved.into_iter().map(|item| guidance_row::<H>(item, look)).collect(),
            look,
        ));
    }

    if let Some(review_id) = &ui.reviewing_watchdog_id
        && let Some(item) = guidance.items.iter().find(|i| &i.id == review_id)
    {
        let req = ApproveWatchdogRequest {
            workspace_id: item.workspace_id.clone(),
            relative_path: item.relative_path.clone(),
            expected_digest: item.digest.clone().unwrap_or_default(),
        };
        let ws_name = item.workspace_name.clone();
        let rel = item.relative_path.clone();
        let wd_title = format!("Approve {}?", item.relative_path);
        let wd_state = DialogState::default();
        let body = col()
            .w_full()
            .gap(12.0)
            .child(
                text(format!("Workspace: {} ({})", item.workspace_name, item.relative_path))
                    .font(t.small)
                    .color(p.text2),
            )
            .child(code_well("SHA-256 digest", item.digest.as_deref().unwrap_or(""), look))
            .child(code_well("WATCHDOG.md contents", item.preview.as_deref().unwrap_or(""), look));
        let wd_footer = dialog_footer_explained::<H>(
            DialogActions {
                key: "watchdog-approve-dialog",
                cancel_label: Some("Cancel"),
                confirm_label: Some("Approve digest"),
                confirm_hidden: false,
                confirm_disabled: item.digest.is_none(),
                confirm_destructive: false,
                on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| {
                    h.settings_ui_mut().subagents.reviewing_watchdog_id = None;
                }),
                on_confirm: Box::new(move |h: &mut H, _tx: &mut Tx| {
                    crate::subagents::folds::keep_open(h);
                    match h.subagent_watchdog_approve(req.clone()) {
                        Ok(()) => {
                            h.settings_ui_mut().subagents.reviewing_watchdog_id = None;
                            h.toast_success(&format!("Approved {rel} for {ws_name}."), None);
                        }
                        Err(err) => h.toast_error(&error_message(&err, "Could not approve WATCHDOG.md."), None),
                    }
                }),
            },
            item.digest.is_none().then_some("No SHA-256 digest is available to approve."),
            &wd_state,
            p,
            t,
        );
        page = page.child(dialog::<H>(
            DialogFrame {
                key: "watchdog-approve-dialog",
                title: &wd_title,
                description: Some(
                    "Pins this file's SHA-256 digest in your trust store. Any edit on disk requires a fresh review.",
                ),
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport: host_viewport(host),
            },
            &wd_state,
            body,
            Some(wd_footer),
            |h: &mut H, _tx: &mut Tx| {
                h.settings_ui_mut().subagents.reviewing_watchdog_id = None;
            },
            m,
            p,
            t,
        ));
    }

    page
}

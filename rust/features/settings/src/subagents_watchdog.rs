//! Settings → Subagents → Watchdog & Verification (`subagent-watchdog-settings.tsx`).
//!
//! Extracted from [`crate::subagents`] to keep each module focused and within file-size hygiene.

use std::rc::Rc;

use aiden_json::Value;
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{radio_dot, switch};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::{BadgeColor, badge, callout, empty_state};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, row, text, text_input};

use crate::Look;
use crate::host::SettingsHost;
use crate::subagents::{
    AgentApprovalStatus, ApproveWatchdogRequest, INHERIT, RevokeWatchdogRequest, code_well, commit_watchdog,
    current_subagent_watchdog, effort_options, error_message, host_viewport, mid_run_interval_access, model_options,
    parse_leading_int, saved_mid_run_interval, subagent_select,
};
use crate::widgets::{field, settings_group_described};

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

    let mut page = col().key("subagent-watchdog-page").w_full().gap(24.0);
    if let Some(err) = &ui.watchdog_error {
        page = page.child(callout(err, None, Some(Tone::Red), p, t));
    }
    if !guidance.enabled {
        page = page.child(callout(
            "Subagent watchdog is disabled by environment configuration (AIDEN_SUBAGENT_WATCHDOG_ENABLED=0). Your preferences stay saved and apply once re-enabled.",
            None,
            Some(Tone::Warning),
            p,
            t,
        ));
    }
    if let Some(err) = &guidance.trust_store_error {
        page = page.child(callout(
            format!("Watchdog guidance trust store could not be read: {err}. Project WATCHDOG.md files are blocked until repaired."),
            None,
            Some(Tone::Red),
            p,
            t,
        ));
    }

    // 1. Deterministic verification
    page = page.child(settings_group_described(
        "watchdog-deterministic",
        "Deterministic verification",
        "Runs locally with zero model calls before subagent acceptance.",
        vec![field(
            "watchdog-lsp-prepass",
            "Workspace LSP pre-pass",
            Some("In Full-permission chats, check TypeScript and JavaScript edits by implementers with the local language server and block newly introduced errors (baseline errors are ignored)."),
            switch(
                "watchdog-lsp-switch",
                "Workspace LSP pre-pass",
                lsp_prepass,
                move |h: &mut H| {
                    let checked = !lsp_prepass;
                    let mut next = current_subagent_watchdog(h);
                    next.insert("lspPrepass", Value::Bool(checked));
                    commit_watchdog(
                        h,
                        next,
                        if checked { "Workspace LSP pre-pass enabled." } else { "Workspace LSP pre-pass disabled." },
                    );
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
        Some(
            "Off by default. When enabled, runs a bounded tool-free JSON review in an isolated process (30\u{a0}s cap, up to 4 reviews per run).",
        ),
        switch(
            "watchdog-enable-switch",
            "Enable second-model watchdog",
            watchdog_enabled,
            move |h: &mut H| {
                let checked = !watchdog_enabled;
                let mut next = current_subagent_watchdog(h);
                next.insert("enabled", Value::Bool(checked));
                commit_watchdog(
                    h,
                    next,
                    if checked { "Subagent watchdog enabled." } else { "Subagent watchdog disabled." },
                );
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
            Some("Connected non-ACP model used for watchdog reviews. Uses only your locally configured providers."),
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
                    commit_watchdog(h, next, "Watchdog model updated.");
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
                    commit_watchdog(h, next, "Watchdog effort updated.");
                }),
                look,
            ),
            FieldLayout::Trailing,
            look,
        ));

        let cadence_card = |value: &'static str, title: &'static str, desc: &'static str, selected: bool| {
            row()
                .key(format!("watchdog-cadence-{value}"))
                .role("radio")
                .label(title)
                .checked(selected)
                .focusable(true)
                .focus_default(p)
                .w_full()
                .items_start()
                .gap(12.0)
                .px(12.0)
                .py(10.0)
                .radius(RADII.control)
                .fill(if selected { p.control } else { p.well })
                .hover_fill(p.control)
                .on_press(move |h: &mut H| {
                    let mut next = current_subagent_watchdog(h);
                    next.insert("cadence", Value::from(value));
                    commit_watchdog(
                        h,
                        next,
                        if value == "mid_run" {
                            "Watchdog cadence set to mid-run and completion."
                        } else {
                            "Watchdog cadence set to completion boundary only."
                        },
                    );
                })
                .child(radio_dot(selected, p))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(title).font(t.small_strong).color(p.text))
                        .child(text(desc).font(t.mini).color(p.text2).wrap()),
                )
        };
        wd_rows.push(
            col()
                .role("radiogroup")
                .label("Review cadence")
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(8.0)
                .child(text("Review cadence").font(t.small_strong).color(p.text))
                .child(
                    text("Choose whether the watchdog reviews only when a subagent finishes or also checks periodically during long runs.")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                )
                .child(cadence_card(
                    "boundary",
                    "Completion boundary only",
                    "Reviews once after a subagent completes when repository changes occurred.",
                    cadence != "mid_run",
                ))
                .child(cadence_card(
                    "mid_run",
                    "Mid-run and completion",
                    "Checks periodically after committed file edits or shell commands and steers if blockers appear (halts after 2 consecutive blockers).",
                    cadence == "mid_run",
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
                    ui.watchdog_error =
                        Some("Mid-run tool-call interval must be a whole number from 1 to 64.".to_owned());
                    return;
                };
                if parsed == saved {
                    let ui = &mut h.settings_ui_mut().subagents;
                    ui.mid_run_interval_dirty = false;
                    ui.watchdog_error = None;
                    return;
                }
                let mut next = current_subagent_watchdog(h);
                next.insert("midRunEveryToolCalls", Value::from(parsed));
                commit_watchdog(
                    h,
                    next,
                    &format!("Watchdog mid-run cadence updated to every {parsed} committed tool calls."),
                );
            };
            wd_rows.push(field(
                "watchdog-mid-run-interval",
                "Mid-run interval (committed tool calls)",
                Some("Run a mid-run check after every N committed file writes or shell calls (1–64, default 8)."),
                text_input(&interval_draft, t.small)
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
                    }),
                FieldLayout::Trailing,
                look,
            ));
        }

        wd_rows.push(field(
            "watchdog-fail-closed",
            "Fail closed if watchdog is unavailable",
            Some("Off by default: a provider timeout or outage falls back to deterministic LSP and acceptance checks with an unavailable badge. Turn on to reject acceptance instead."),
            switch(
                "watchdog-fail-closed-switch",
                "Fail closed if watchdog is unavailable",
                fail_closed,
                move |h: &mut H| {
                    let checked = !fail_closed;
                    let mut next = current_subagent_watchdog(h);
                    next.insert("failClosedOnError", Value::Bool(checked));
                    commit_watchdog(
                        h,
                        next,
                        if checked {
                            "Watchdog will fail closed on provider outages."
                        } else {
                            "Watchdog will fall back to deterministic checks on provider outages."
                        },
                    );
                },
                p,
            ),
            FieldLayout::Trailing,
            look,
        ));
    }

    page = page.child(settings_group_described(
        "watchdog-second-model",
        "Second-model subagent watchdog",
        "Optional, tool-free review of subagent edits against their task. Runs for workspace subagents only (never Bots or nested depth-2 children) and never approves or bypasses human tool approvals.",
        wd_rows,
        look,
    ));

    // 3. Trusted workspace WATCHDOG.md guidance
    let guidance_rows = if guidance.items.is_empty() {
        vec![empty_state(
            "No workspace WATCHDOG.md files found",
            Some("Add .aiden/WATCHDOG.md in a workspace to define project-specific watchdog rules. Every file requires digest-pinned approval before injection.".to_owned()),
            None,
            true,
            p,
            t,
        )]
    } else {
        guidance
            .items
            .iter()
            .map(|item| {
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
                    let btn_label =
                        if item.status == AgentApprovalStatus::Changed { "Review update" } else { "Inspect & approve" };
                    controls = controls.child(
                        Button::new(format!("watchdog-inspect-{}", item.id), btn_label)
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
                        AgentApprovalStatus::Approved => {
                            "Digest verified. Injected into watchdog reviews for this workspace."
                        }
                        AgentApprovalStatus::Changed => {
                            "File changed since approval. Ignored until you approve the updated digest."
                        }
                        _ => "Ignored by watchdog runs until you inspect and approve its exact SHA-256 digest.",
                    })),
                    controls,
                    FieldLayout::Trailing,
                    look,
                )
            })
            .collect()
    };

    page = page.child(settings_group_described(
        "watchdog-guidance",
        "Trusted workspace WATCHDOG.md guidance",
        "Optional repository checklist (.aiden/WATCHDOG.md or WATCHDOG.md, up to 16 KiB). Ignored until you inspect and approve its exact SHA-256 digest.",
        guidance_rows,
        look,
    ));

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
        let wd_footer = dialog_footer::<H>(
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
                on_confirm: Box::new(move |h: &mut H, _tx: &mut Tx| match h.subagent_watchdog_approve(req.clone()) {
                    Ok(()) => {
                        h.settings_ui_mut().subagents.reviewing_watchdog_id = None;
                        h.toast_success(&format!("Approved {rel} for {ws_name}."), None);
                    }
                    Err(err) => h.toast_error(&error_message(&err, "Could not approve WATCHDOG.md."), None),
                }),
            },
            &wd_state,
            p,
            t,
        );
        page = page.child(dialog::<H>(
            DialogFrame {
                key: "watchdog-approve-dialog",
                title: &wd_title,
                description: Some("Approving pins this file's exact SHA-256 digest in your profile trust store. Any edit on disk invalidates approval until you review it again."),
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

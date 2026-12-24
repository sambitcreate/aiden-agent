//! Notification settings popover (quiet hours + daily cap), one-shot/expiry labels, and
//! "Fix with Aiden" prompt builders (`renderer/components/scheduled-tasks-view.tsx` +
//! `renderer/lib/scheduled-task-view.ts`, PR #1084 / UI-21).

use aiden_schedule::settings::SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX;
use aiden_schedule::types::{ScheduledTask, ScheduledTaskMode, ScheduledTaskQuietHours};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, input};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, col, el, row, text};

use crate::host::{ScheduledLook, ScheduledViewHost};

/// Validate `"HH:MM"` (`00:00`..`23:59`).
pub fn validate_quiet_time_hhmm(value: &str) -> bool {
    let bytes = value.trim().as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return false;
    }
    let Ok(hh) = value.trim()[0..2].parse::<u32>() else { return false };
    let Ok(mm) = value.trim()[3..5].parse::<u32>() else { return false };
    hh < 24 && mm < 60
}

/// Parse daily notification limit text (`0` = unlimited, up to `50`).
pub fn parse_daily_limit_text(value: &str) -> Option<u32> {
    let trimmed = value.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: u32 = trimmed.parse().ok()?;
    (parsed <= SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX).then_some(parsed)
}

/// Format an epoch-ms timestamp cleanly as `YYYY-MM-DD HH:MM` in `timezone` (or UTC fallback).
pub fn format_timestamp_in_tz(epoch_ms: i64, timezone: &str) -> String {
    let secs = epoch_ms.div_euclid(1_000);
    if let Some(dt) = aiden_schedule::tz::to_local_datetime(timezone, secs) {
        return format!(
            "{:04}-{:02}-{:02} {:02}:{:02} ({timezone})",
            dt.year(),
            dt.month() as u8,
            dt.day(),
            dt.hour(),
            dt.minute()
        );
    }
    if let Some(dt) = aiden_schedule::tz::to_local_datetime("UTC", secs) {
        return format!(
            "{:04}-{:02}-{:02} {:02}:{:02} (UTC)",
            dt.year(),
            dt.month() as u8,
            dt.day(),
            dt.hour(),
            dt.minute()
        );
    }
    epoch_ms.to_string()
}

/// `formatOneShotSchedule`: human-readable label for a one-shot `runAt` schedule.
pub fn format_one_shot_schedule(run_at_ms: i64, timezone: &str) -> String {
    format!("Once on {}", format_timestamp_in_tz(run_at_ms, timezone))
}

/// `formatExpiryLabel`: human-readable label for an `expiresAt` auto-stop deadline.
pub fn format_expiry_label(expires_at_ms: i64, timezone: &str) -> String {
    format!("Stops {}", format_timestamp_in_tz(expires_at_ms, timezone))
}

/// `buildFixScheduledTaskPrompt`: prefilled chat prompt for **Fix with Aiden** on a failed task.
pub fn build_fix_scheduled_task_prompt(task: &ScheduledTask) -> String {
    let mut lines = vec![
        format!("Please help me diagnose and fix my scheduled task \"{}\".", task.name),
        format!("Task ID: {}", task.id),
        format!("Mode: {}", if task.mode == ScheduledTaskMode::Script { "script" } else { "llm" }),
    ];
    if let Some(err) = task.last_error.as_deref().filter(|s| !s.trim().is_empty()) {
        lines.push(format!("Last error: {}", err.trim()));
    }
    if let Some(prompt) = task.prompt.as_deref().filter(|s| !s.trim().is_empty()) {
        let preview: String = prompt.trim().chars().take(400).collect();
        lines.push(format!("Instructions: {preview}"));
    }
    lines.push("Explain what went wrong and propose a concrete fix before changing the task.".to_owned());
    lines.join("\n")
}

/// Prefilled chat prompt for **Fix with Aiden** on a failed Bot routine (PR #1084 `bot-routines.tsx`).
pub fn build_fix_bot_routine_prompt(
    bot_name: &str,
    routine_name: &str,
    prompt: &str,
    last_error: Option<&str>,
) -> String {
    let mut lines = vec![format!("Please help me fix the \"{routine_name}\" routine for {bot_name}.")];
    if let Some(err) = last_error.filter(|s| !s.trim().is_empty()) {
        lines.push(format!("Last error: {}", err.trim()));
    }
    if !prompt.trim().is_empty() {
        let preview: String = prompt.trim().chars().take(400).collect();
        lines.push(format!("Routine instructions: {preview}"));
    }
    lines.push("Explain why it failed and propose an updated routine.".to_owned());
    lines.join("\n")
}

fn quiet_start_access<H: ScheduledViewHost>(h: &mut H) -> &mut TextEdit {
    &mut h.scheduled_view_state_mut().notification_popover.quiet_start
}
fn quiet_end_access<H: ScheduledViewHost>(h: &mut H) -> &mut TextEdit {
    &mut h.scheduled_view_state_mut().notification_popover.quiet_end
}
fn daily_limit_access<H: ScheduledViewHost>(h: &mut H) -> &mut TextEdit {
    &mut h.scheduled_view_state_mut().notification_popover.daily_limit
}

fn open_or_toggle_popover<H: ScheduledViewHost>(h: &mut H) {
    let st = h.scheduled_view_state_mut();
    let next_open = !st.notification_popover.open;
    st.notification_popover.open = next_open;
    st.notification_popover.error = None;
    if next_open && let Some(settings) = &st.settings {
        st.notification_popover.quiet_enabled = settings.quiet_hours.as_ref().is_some_and(|q| q.enabled);
        let start = settings.quiet_hours.as_ref().map_or("22:00", |q| q.start.as_str());
        let end = settings.quiet_hours.as_ref().map_or("07:00", |q| q.end.as_str());
        let limit = settings.daily_notification_limit.unwrap_or(20);
        st.notification_popover.quiet_start = TextEdit::new(start);
        st.notification_popover.quiet_end = TextEdit::new(end);
        st.notification_popover.daily_limit = TextEdit::new(limit.to_string());
    }
}

fn save_popover<H: ScheduledViewHost>(h: &mut H) {
    let (quiet_enabled, start, end, limit_text) = {
        let pop = &h.scheduled_view_state().notification_popover;
        (
            pop.quiet_enabled,
            pop.quiet_start.text.trim().to_owned(),
            pop.quiet_end.text.trim().to_owned(),
            pop.daily_limit.text.clone(),
        )
    };
    let Some(limit) = parse_daily_limit_text(&limit_text) else {
        h.scheduled_view_state_mut().notification_popover.error =
            Some("Daily notification limit must be a whole number from 0 to 50.".to_owned());
        return;
    };
    if quiet_enabled && (!validate_quiet_time_hhmm(&start) || !validate_quiet_time_hhmm(&end)) {
        h.scheduled_view_state_mut().notification_popover.error =
            Some("Use 24-hour HH:MM times for quiet hours (for example 22:00 to 07:00).".to_owned());
        return;
    }
    let quiet = Some(ScheduledTaskQuietHours { enabled: quiet_enabled, start, end });
    match h.scheduled_save_notification_settings(quiet, limit) {
        Ok(()) => {
            let pop = &mut h.scheduled_view_state_mut().notification_popover;
            pop.open = false;
            pop.error = None;
        }
        Err(err) => {
            h.scheduled_view_state_mut().notification_popover.error = Some(err);
        }
    }
}

/// Toolbar button opening the Notification settings popover (`aria-label="Notification settings"`).
pub fn notification_settings_button<H: ScheduledViewHost>(host: &H, disabled: bool, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let _ = host;
    Button::<H>::new("sched-notification-settings-btn", "Notification settings")
        .variant(Variant::Filled)
        .icon(&aiden_icons::lucide::SLIDERS_HORIZONTAL)
        .icon_only()
        .disabled(disabled)
        .on_press(|h, _| open_or_toggle_popover(h))
        .build(p, t)
}

/// Overlay card for Notification settings (quiet hours + daily cap) when open.
pub fn notification_settings_popover<H: ScheduledViewHost>(host: &H, look: &ScheduledLook) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let pop = &host.scheduled_view_state().notification_popover;
    if !pop.open {
        return None;
    }
    let quiet_enabled = pop.quiet_enabled;
    let limit_valid = parse_daily_limit_text(&pop.daily_limit.text).is_some();
    let times_valid = !quiet_enabled
        || (validate_quiet_time_hhmm(&pop.quiet_start.text) && validate_quiet_time_hhmm(&pop.quiet_end.text));
    let can_save = limit_valid && times_valid && !pop.saving;

    let mut card = col()
        .key("sched-notification-settings-popover")
        .role("dialog")
        .label("Notification settings")
        .w(320.0)
        .padding(16.0)
        .gap(12.0)
        .radius(RADII.card)
        .fill(p.popover)
        .child(col().gap(2.0).child(text("Notification settings").font(t.strong).color(p.text)).child(
            text("Defer notifications during quiet hours and limit daily alerts.").font(t.small).color(p.text2).wrap(),
        ))
        .child(el().role("separator").h(1.0).w_full().fill(p.separator))
        .child(
            row()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(text("Quiet hours").font(t.strong_plain).color(p.text))
                .child(switch::<H>(
                    "sched-quiet-hours-switch",
                    "Enable quiet hours",
                    quiet_enabled,
                    move |h| h.scheduled_view_state_mut().notification_popover.quiet_enabled = !quiet_enabled,
                    p,
                )),
        );

    if quiet_enabled {
        card = card.child(
            row()
                .gap(8.0)
                .child(col().grow(1.0).gap(4.0).child(text("Start").font(t.small).color(p.text2)).child(input::<H>(
                    "sched-quiet-start",
                    "Quiet hours start",
                    &pop.quiet_start,
                    quiet_start_access::<H>,
                    "22:00",
                    (!validate_quiet_time_hhmm(&pop.quiet_start.text), false),
                    Focus {
                        focused: pop.focused == Some("start"),
                        set: |h: &mut H, on| {
                            h.scheduled_view_state_mut().notification_popover.focused = on.then_some("start");
                        },
                    },
                    p,
                    t,
                )))
                .child(col().grow(1.0).gap(4.0).child(text("End").font(t.small).color(p.text2)).child(input::<H>(
                    "sched-quiet-end",
                    "Quiet hours end",
                    &pop.quiet_end,
                    quiet_end_access::<H>,
                    "07:00",
                    (!validate_quiet_time_hhmm(&pop.quiet_end.text), false),
                    Focus {
                        focused: pop.focused == Some("end"),
                        set: |h: &mut H, on| {
                            h.scheduled_view_state_mut().notification_popover.focused = on.then_some("end");
                        },
                    },
                    p,
                    t,
                ))),
        );
    }

    card = card.child(
        col()
            .gap(4.0)
            .child(text("Daily notification limit").font(t.strong_plain).color(p.text))
            .child(text("0 = unlimited, up to 50 per day (default 20).").font(t.small).color(p.text2).wrap())
            .child(input::<H>(
                "sched-daily-limit",
                "Daily notification limit",
                &pop.daily_limit,
                daily_limit_access::<H>,
                "20",
                (!limit_valid, false),
                Focus {
                    focused: pop.focused == Some("limit"),
                    set: |h: &mut H, on| {
                        h.scheduled_view_state_mut().notification_popover.focused = on.then_some("limit");
                    },
                },
                p,
                t,
            )),
    );

    if let Some(err) = &pop.error {
        card = card.child(text(err.clone()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
    }

    card = card.child(
        row()
            .justify_end()
            .gap(8.0)
            .child(
                Button::<H>::new("sched-notif-cancel", "Cancel")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(|h, _| h.scheduled_view_state_mut().notification_popover.open = false)
                    .build(p, t),
            )
            .child(
                Button::<H>::new("sched-notif-save", "Save")
                    .size(Size::Small)
                    .variant(Variant::Accent)
                    .disabled(!can_save)
                    .on_press(|h, _| save_popover(h))
                    .build(p, t),
            ),
    );

    Some(el().key("sched-notification-settings-layer").w_full().h_full().items_end().pt(56.0).pr(20.0).child(card))
}

//! The Notification settings popover: quiet hours and the daily alert limit
//! (`NotificationSettingsPopover` in `renderer/components/scheduled-tasks-view.tsx`).

use aiden_schedule::settings::SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX;
use aiden_schedule::types::ScheduledTaskQuietHours;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::overlay::{menu_trigger, popover};
use aiden_ui::pal::Tone;
use rune::{Align, El, Side, TextEdit, Tx, col, el, row, text};

use crate::host::{NotificationSettingsDraft, ScheduledLook, ScheduledViewHost, ScheduledViewState};
use crate::task_view::time_fields;

/// The toolbar button that opens the popover.
pub const NOTIFICATION_SETTINGS_KEY: &str = "sched-notification-settings";

/// The daily limit as typed: a whole number from 0 (no limit) to 50.
pub fn parse_daily_limit(value: &str) -> Option<u32> {
    let trimmed = value.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse().ok().filter(|limit| *limit <= SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX)
}

/// What Save stores, or the line that says why it can't.
pub fn notification_settings_input(
    draft: &NotificationSettingsDraft,
) -> Result<(ScheduledTaskQuietHours, u32), &'static str> {
    let limit = parse_daily_limit(&draft.daily_limit.text).ok_or("Enter a whole number from 0 to 50.")?;
    let (start, end) = (draft.quiet_start.text.trim(), draft.quiet_end.text.trim());
    if draft.quiet_enabled && (time_fields(start).is_none() || time_fields(end).is_none()) {
        return Err("Enter valid 24-hour HH:MM quiet hours.");
    }
    // Times are kept while quiet hours are off, so a half-typed one falls back to the default.
    let or_default = |time: &str, default: &str| if time_fields(time).is_some() { time } else { default }.to_owned();
    let quiet = ScheduledTaskQuietHours {
        enabled: draft.quiet_enabled,
        start: or_default(start, "22:00"),
        end: or_default(end, "07:00"),
    };
    Ok((quiet, limit))
}

fn draft_mut<H: ScheduledViewHost>(h: &mut H) -> &mut NotificationSettingsDraft {
    &mut h.scheduled_view_state_mut().notification_popover
}

fn set_focused<H: ScheduledViewHost>(h: &mut H, field: &'static str, on: bool) {
    let draft = draft_mut(h);
    if on {
        draft.focused = Some(field);
    } else if draft.focused == Some(field) {
        draft.focused = None;
    }
}

fn toggle<H: ScheduledViewHost>(h: &mut H) {
    let st = h.scheduled_view_state_mut();
    if st.notification_popover.open {
        st.notification_popover.open = false;
        return;
    }
    let mut draft = NotificationSettingsDraft { open: true, ..NotificationSettingsDraft::default() };
    if let Some(settings) = &st.settings {
        if let Some(quiet) = &settings.quiet_hours {
            draft.quiet_enabled = quiet.enabled;
            draft.quiet_start = TextEdit::new(&quiet.start);
            draft.quiet_end = TextEdit::new(&quiet.end);
        }
        if let Some(limit) = settings.daily_notification_limit {
            draft.daily_limit = TextEdit::new(limit.to_string());
        }
    }
    st.notification_popover = draft;
}

/// Save, or Enter in a field. A failed save keeps the popover open; the host says what went wrong.
fn save<H: ScheduledViewHost>(h: &mut H, _tx: &mut Tx) {
    let Ok((quiet, limit)) = notification_settings_input(draft_mut(h)) else { return };
    if h.scheduled_save_notification_settings(quiet, limit) {
        draft_mut(h).open = false;
    }
}

/// The toolbar's Notification settings button.
pub fn notification_settings_button<H: ScheduledViewHost>(st: &ScheduledViewState, look: &ScheduledLook) -> El {
    menu_trigger(
        Button::<H>::new(NOTIFICATION_SETTINGS_KEY, "Notification settings")
            .variant(Variant::Filled)
            .icon(&aiden_icons::lucide::SLIDERS_HORIZONTAL)
            .icon_only()
            .disabled(st.settings.is_none() || st.settings_error.is_some())
            .on_press(|h, _| toggle(h))
            .build(&look.p, &look.t),
        st.notification_popover.open,
    )
}

/// A setting's name and its line of help.
fn copy(label: &str, help: &str, look: &ScheduledLook) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(label.to_owned()).font(look.t.small_strong).color(look.p.text))
        .child(text(help.to_owned()).font(look.t.small).color(look.p.text2).mt(2.0).wrap())
}

/// The popover, while it is open.
pub fn notification_settings_popover<H: ScheduledViewHost>(
    st: &ScheduledViewState,
    look: &ScheduledLook,
) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let draft = &st.notification_popover;
    if !draft.open {
        return None;
    }
    let problem = notification_settings_input(draft).err();
    let quiet_on = draft.quiet_enabled;
    let separator = || el().role("separator").h(1.0).w_full().fill(p.separator);
    let mut body = col()
        .w(288.0)
        .gap(12.0)
        .child(
            col().child(text("Notification settings").font(t.strong).color(p.text)).child(
                text("Defer notifications during quiet hours and limit daily alerts.")
                    .font(t.small)
                    .color(p.text2)
                    .mt(2.0)
                    .wrap(),
            ),
        )
        .child(separator())
        .child(
            row()
                .items_center()
                .gap(12.0)
                .child(copy("Quiet hours", "Hold notifications until quiet hours end.", look))
                .child(switch::<H>(
                    "sched-quiet-hours",
                    "Quiet hours",
                    quiet_on,
                    move |h| draft_mut(h).quiet_enabled = !quiet_on,
                    p,
                )),
        );
    if quiet_on {
        let time = |label: &str, field: El| {
            col()
                .grow(1.0)
                .min_w(0.0)
                .w(0.0)
                .gap(4.0)
                .child(text(label.to_owned()).font(t.small).color(p.text3))
                .child(field)
        };
        body = body.child(
            row()
                .key("sched-quiet-times")
                .gap(8.0)
                .child(time(
                    "Start",
                    input_submitting::<H>(
                        "sched-quiet-start",
                        "Quiet hours start",
                        &draft.quiet_start,
                        |h| &mut draft_mut(h).quiet_start,
                        "22:00",
                        (time_fields(draft.quiet_start.text.trim()).is_none(), false),
                        Focus { focused: draft.focused == Some("start"), set: |h, on| set_focused(h, "start", on) },
                        Some(save::<H>),
                        p,
                        t,
                    ),
                ))
                .child(time(
                    "End",
                    input_submitting::<H>(
                        "sched-quiet-end",
                        "Quiet hours end",
                        &draft.quiet_end,
                        |h| &mut draft_mut(h).quiet_end,
                        "07:00",
                        (time_fields(draft.quiet_end.text.trim()).is_none(), false),
                        Focus { focused: draft.focused == Some("end"), set: |h, on| set_focused(h, "end", on) },
                        Some(save::<H>),
                        p,
                        t,
                    ),
                )),
        );
    }
    body = body.child(separator()).child(
        row()
            .items_center()
            .gap(12.0)
            .child(copy("Daily notification limit", "0 disables the cap (max 50).", look))
            .child(
                input_submitting::<H>(
                    "sched-daily-limit",
                    "Daily notification limit",
                    &draft.daily_limit,
                    |h| &mut draft_mut(h).daily_limit,
                    "20",
                    (parse_daily_limit(&draft.daily_limit.text).is_none(), false),
                    Focus { focused: draft.focused == Some("limit"), set: |h, on| set_focused(h, "limit", on) },
                    Some(save::<H>),
                    p,
                    t,
                )
                .w(80.0),
            ),
    );
    if let Some(problem) = problem {
        body = body.child(
            text(problem)
                .key("sched-notifications-problem")
                .role("alert")
                .font(t.small)
                .color(p.status(Tone::Red).ink)
                .wrap(),
        );
    }
    body = body.child(
        row()
            .justify_end()
            .gap(8.0)
            .pt(4.0)
            .child(
                Button::<H>::new("sched-notifications-cancel", "Cancel")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(|h, _| draft_mut(h).open = false)
                    .build(p, t),
            )
            .child(
                Button::<H>::new("sched-notifications-save", "Save")
                    .size(Size::Small)
                    .variant(Variant::Accent)
                    .disabled(problem.is_some())
                    .on_press(save)
                    .build(p, t),
            ),
    );
    Some(
        popover(
            "sched-notification-settings-popover",
            NOTIFICATION_SETTINGS_KEY,
            body,
            16.0,
            |h: &mut H, _tx: &mut Tx| draft_mut(h).open = false,
            &look.m,
            p,
        )
        .label("Notification settings")
        // The list below the toolbar is drawn after it.
        .raise()
        .anchored(NOTIFICATION_SETTINGS_KEY.to_owned(), Side::Bottom, Align::End, 6.0),
    )
}

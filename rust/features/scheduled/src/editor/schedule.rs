//! When a scheduled task runs: its repeat or one time, its time zone, the next runs, and when it
//! stops for good.

use aiden_schedule::types::{ScheduledTaskInput, ScheduledTaskMode};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::date_time::{
    DateTimeValue, DateValue, PickerHandlers, TimeValue, date_time_popover, time_input, with_calendar_button,
};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, col, row, text};

use super::checks::precheck_fields;
use super::controls::{
    MENUS, Opt, cron_access, cron_focus, disclosure, editor_mut, expires_access, expires_focus, field_error,
    minutes_access, minutes_focus, opt, row_field, run_at_access, run_at_focus, select_control, small,
};
use super::review::editor_submit;
use super::validation::{Expiry, run_time_fits};
use super::{CADENCE_OPTIONS, CalendarField, EditorAction, EditorSelect, ScheduledEditorState, WEEKDAYS};
use crate::host::{ScheduledLook, ScheduledViewHost};
use crate::task_view::{ScheduleCadenceKind, ScheduleDraft, format_one_shot_schedule, format_schedule, time_fields};

/// `upcomingLabel`: "Mon, Dec 8, 9:00 AM" in this computer's time.
pub fn upcoming_label(timestamp_ms: i64) -> String {
    let zone = aiden_schedule::tz::system_timezone();
    let Some(at) = aiden_schedule::tz::to_local_datetime(&zone, timestamp_ms.div_euclid(1000)) else {
        return String::new();
    };
    let hour = at.hour();
    let weekday = at.weekday().to_string();
    let month = at.month().to_string();
    format!(
        "{}, {} {}, {}:{:02} {}",
        &weekday[..3],
        &month[..3],
        at.day(),
        if hour % 12 == 0 { 12 } else { hour % 12 },
        at.minute(),
        if hour < 12 { "AM" } else { "PM" }
    )
}

/// `at_ms` on this computer's clock.
pub(super) fn civil_datetime(at_ms: i64) -> Option<DateTimeValue> {
    let at = aiden_schedule::tz::to_local_datetime(&aiden_schedule::tz::system_timezone(), at_ms.div_euclid(1_000))?;
    Some(DateTimeValue::new(
        DateValue::new(at.year(), u8::from(at.month()), at.day())?,
        TimeValue::hm(at.hour(), at.minute())?,
    ))
}

/// A date and time as Chromium's `datetime-local` input reads: "12/24/2026, 09:30 AM".
pub(super) fn datetime_text(at: DateTimeValue) -> String {
    let (date, time) = (at.date(), at.time());
    let (hour, pm) = time.hour12();
    format!(
        "{:02}/{:02}/{:04}, {hour:02}:{:02} {}",
        date.month(),
        date.day(),
        date.year(),
        time.minute(),
        if pm { "PM" } else { "AM" }
    )
}

/// `toDatetimeLocalValue`: "12/24/2026, 09:30 AM" on this computer's clock, empty without a time.
pub fn format_datetime_input(at_ms: Option<i64>) -> String {
    at_ms.and_then(civil_datetime).map_or_else(String::new, datetime_text)
}

/// "9:30", "09:30" or "9:30 PM" as a 24-hour clock's hour and minute.
fn typed_time(time: &str) -> Option<(u8, u8)> {
    let time = time.trim();
    let (digits, pm) = match time.to_ascii_lowercase() {
        t if t.ends_with("am") => (time.get(..time.len() - 2)?.trim_end().to_owned(), Some(false)),
        t if t.ends_with("pm") => (time.get(..time.len() - 2)?.trim_end().to_owned(), Some(true)),
        _ => (time.to_owned(), None),
    };
    let (hour, minute) = time_fields(&format!("{digits:0>5}"))?;
    let (hour, minute) = (u8::try_from(hour).ok()?, u8::try_from(minute).ok()?);
    match pm {
        None => Some((hour, minute)),
        Some(_) if !(1..=12).contains(&hour) => None,
        Some(pm) => Some((hour % 12 + if pm { 12 } else { 0 }, minute)),
    }
}

/// `fromDatetimeLocalValue`: a typed "12/24/2026, 9:30 AM" or "2026-12-24T09:30" (or with a space)
/// on this computer's clock, in milliseconds.
pub fn parse_datetime_input(value: &str) -> Option<i64> {
    let (date, time) = value.trim().split_once(['T', ',', ' '])?;
    let (hour, minute) = typed_time(time)?;
    let (year, month, day) = if date.contains('/') {
        let mut parts = date.splitn(3, '/');
        let (month, day, year) = (parts.next()?, parts.next()?, parts.next()?);
        (year, month, day)
    } else {
        let mut parts = date.splitn(3, '-');
        (parts.next()?, parts.next()?, parts.next()?)
    };
    if year.len() != 4
        || ![year, month, day].iter().all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let local =
        aiden_schedule::tz::make_local(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?, hour, minute, 0)?;
    aiden_schedule::tz::from_local_datetime(&aiden_schedule::tz::system_timezone(), local)
        .and_then(|secs| secs.checked_mul(1_000))
}

/// A date and time field: typed text, and a calendar behind the button at its end.
fn datetime_field<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    field: CalendarField,
    invalid: bool,
    now_ms: i64,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let access: fn(&mut H) -> &mut TextEdit = match field {
        CalendarField::RunAt => run_at_access::<H>,
        CalendarField::Expires => expires_access::<H>,
    };
    let (key, label, edit, focus) = match field {
        CalendarField::RunAt => (
            "sched-editor-run-at",
            "One-shot run date and time",
            &ed.run_at,
            Focus { focused: ed.focused == Some("run_at"), set: run_at_focus::<H> },
        ),
        CalendarField::Expires => (
            "sched-editor-expires",
            "Stop automatically date and time",
            &ed.expires_at,
            Focus { focused: ed.focused == Some("expires_at"), set: expires_focus::<H> },
        ),
    };
    let input = input_submitting::<H>(
        key,
        label,
        edit,
        access,
        "MM/DD/YYYY, HH:MM AM",
        (invalid, false),
        focus,
        Some(editor_submit::<H>),
        p,
        t,
    );
    let open = ed.open_calendar == Some(field);
    let input = with_calendar_button::<H>(
        input,
        key,
        label,
        open,
        move |h, tx| {
            h.scheduled_editor_action(EditorAction::ToggleCalendar(field));
            let ed = editor_mut(h);
            if ed.open_calendar == Some(field) {
                tx.focus(ed.calendar.first_focus(key), tx.focus_visible());
            }
        },
        p,
        t,
    );
    let today = civil_datetime(now_ms).map(DateTimeValue::date);
    let (Some(today), true) = (today, open) else { return input };
    // `minDatetime` and `maxDatetime`: from now to a year ahead.
    let last = today.add_days(366).unwrap_or(today);
    let calendar = date_time_popover::<H>(
        key,
        label,
        &ed.calendar,
        today,
        (today, last),
        PickerHandlers {
            access: |h| &mut editor_mut(h).calendar,
            change: |h, value| h.scheduled_editor_action(EditorAction::PickDateTime(value)),
            dismiss: |h, _| h.scheduled_editor_action(EditorAction::CloseCalendar),
        },
        &look.m,
        p,
        t,
    );
    input.portal(MENUS, calendar)
}

/// "Stop automatically", and Clear once a time is set.
pub(super) fn expiry_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    now_ms: i64,
    look: &ScheduledLook,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let expiry = ed.expiry(now_ms);
    let invalid = expiry == Expiry::Invalid;
    let mut control = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(datetime_field::<H>(ed, CalendarField::Expires, invalid, now_ms, look).grow(1.0).min_w(0.0));
    if expiry != Expiry::Unset {
        control = control.child(
            Button::<H>::new("sched-editor-expires-clear", "Clear")
                .size(Size::Small)
                .variant(Variant::Transparent)
                .on_press(|h, _| h.scheduled_editor_action(EditorAction::ClearExpiry))
                .build(p, t),
        );
    }
    let mut rows = vec![row_field(
        "sched-editor-expires-field",
        "Stop automatically",
        Some("Optional. Task stops for good after this date and time (required for sub-minute JS checks)."),
        control,
        FieldLayout::Split,
        look,
    )];
    if invalid {
        rows.push(field_error("Choose a stop date and time in the future (up to 1 year ahead).", look));
    }
    rows
}

/// The schedule's rows, and the folds under them: main's `<details>` have no hairline of their own.
pub(super) fn schedule_fields<H: ScheduledViewHost>(
    host: &H,
    ed: &ScheduledEditorState,
    d: &ScheduledTaskInput,
    schedule: &ScheduleDraft,
    preview: &Result<Vec<i64>, String>,
    look: &ScheduledLook,
) -> (Vec<El>, Option<El>) {
    let (p, t) = (&look.p, &look.t);
    let once = schedule.cadence == ScheduleCadenceKind::Once;
    let local = aiden_schedule::tz::system_timezone();
    let tz = d.timezone.clone().unwrap_or_else(|| local.clone());
    let mut rows = Vec::new();
    let cadence_options: Vec<Opt> = CADENCE_OPTIONS.iter().map(|(c, l)| opt(c.as_str(), *l)).collect();
    rows.push(row_field(
        "sched-editor-repeat-field",
        "Repeat",
        None,
        select_control::<H>(ed, EditorSelect::Repeat, schedule.cadence.as_str(), "", &cadence_options, false, look),
        FieldLayout::Split,
        look,
    ));
    match schedule.cadence {
        ScheduleCadenceKind::Once => {
            let at = d.run_at.flatten().filter(|at| run_time_fits(*at, host.scheduled_now_ms()));
            let description = at.map_or_else(
                || "Runs once at this date and time, up to 1 year ahead.".to_owned(),
                |at| format_one_shot_schedule(at, &tz),
            );
            rows.push(row_field(
                "sched-editor-run-at-field",
                "Run at",
                Some(&description),
                datetime_field::<H>(ed, CalendarField::RunAt, at.is_none(), host.scheduled_now_ms(), look),
                FieldLayout::Split,
                look,
            ));
            if at.is_none() {
                rows.push(field_error("Choose a date and time in the future (up to 1 year ahead).", look));
            }
        }
        ScheduleCadenceKind::Minutes => rows.push(row_field(
            "sched-editor-interval",
            "Interval",
            Some("From 2 to 59 minutes."),
            row()
                .items_center()
                .gap(8.0)
                .child(
                    input_submitting::<H>(
                        "sched-editor-minutes",
                        "Minutes between runs",
                        &ed.minutes,
                        minutes_access::<H>,
                        "",
                        (false, false),
                        Focus { focused: ed.focused == Some("minutes"), set: minutes_focus::<H> },
                        Some(editor_submit::<H>),
                        p,
                        t,
                    )
                    .w(96.0),
                )
                .child(text("minutes").font(t.small).color(p.text2)),
            FieldLayout::Trailing,
            look,
        )),
        ScheduleCadenceKind::Hourly => {
            let current = schedule.time.get(3..).unwrap_or("00").to_owned();
            let mut minutes: Vec<String> = ["00", "15", "30", "45"].iter().map(|s| (*s).to_owned()).collect();
            if !minutes.contains(&current) {
                minutes.push(current.clone());
            }
            minutes.sort();
            let options: Vec<Opt> = minutes
                .iter()
                .map(|m| {
                    opt(
                        m.clone(),
                        if m == "00" { "At the start of the hour".to_owned() } else { format!("{m} minutes past") },
                    )
                })
                .collect();
            rows.push(row_field(
                "sched-editor-minute-field",
                "Minute",
                None,
                select_control::<H>(ed, EditorSelect::Minute, &current, "", &options, false, look),
                FieldLayout::Split,
                look,
            ));
        }
        ScheduleCadenceKind::Weekly => {
            let options: Vec<Opt> = WEEKDAYS.iter().enumerate().map(|(i, d)| opt(i.to_string(), *d)).collect();
            rows.push(row_field(
                "sched-editor-day-field",
                "Day",
                None,
                select_control::<H>(
                    ed,
                    EditorSelect::Weekday,
                    &schedule.weekday.to_string(),
                    "",
                    &options,
                    false,
                    look,
                ),
                FieldLayout::Split,
                look,
            ));
        }
        ScheduleCadenceKind::Monthly => {
            let options: Vec<Opt> = (1..=31).map(|d: i64| opt(d.to_string(), d.to_string())).collect();
            rows.push(row_field(
                "sched-editor-month-day-field",
                "Day of month",
                None,
                select_control::<H>(
                    ed,
                    EditorSelect::MonthDay,
                    &schedule.month_day.to_string(),
                    "",
                    &options,
                    false,
                    look,
                ),
                FieldLayout::Split,
                look,
            ));
        }
        _ => {}
    }
    if matches!(
        schedule.cadence,
        ScheduleCadenceKind::Daily
            | ScheduleCadenceKind::Weekdays
            | ScheduleCadenceKind::Weekly
            | ScheduleCadenceKind::Monthly
    ) {
        rows.push(row_field(
            "sched-editor-time-field",
            "Time",
            None,
            time_input::<H>(
                "sched-editor-time",
                "Scheduled task time",
                &ed.clock,
                |h| &mut editor_mut(h).clock,
                |h, time| h.scheduled_editor_action(EditorAction::PickTime(time)),
                p,
                t,
            ),
            FieldLayout::Split,
            look,
        ));
    }
    let mut zones = vec![local.clone()];
    if tz != local {
        zones.push(tz.clone());
    }
    let listed =
        if ed.open_select == Some(EditorSelect::Timezone) { aiden_schedule::tz::available_timezones() } else { &[] };
    for zone in std::iter::once("UTC").chain(listed.iter().map(String::as_str)) {
        if zone != local && zone != tz && (zone != "UTC" || zones.iter().all(|z| z != "UTC")) {
            zones.push(zone.to_owned());
        }
    }
    let options: Vec<Opt> = zones
        .iter()
        .map(|z| opt(z.clone(), if *z == local { format!("Local time · {z}") } else { z.clone() }))
        .collect();
    rows.push(row_field(
        "sched-editor-timezone-field",
        "Time zone",
        None,
        select_control::<H>(ed, EditorSelect::Timezone, &tz, "", &options, false, look),
        FieldLayout::Split,
        look,
    ));
    if once {
        return (rows, None);
    }
    let preview_body = match preview {
        Err(e) => small(e.clone(), p.status(Tone::Red).ink, look).role("alert"),
        Ok(runs) if !runs.is_empty() => {
            let mut list = col().key("sched-editor-preview").role("list").gap(4.0);
            for (i, run) in runs.iter().enumerate() {
                list = list.child(
                    text(upcoming_label(*run))
                        .key(format!("sched-editor-preview-{i}"))
                        .role("listitem")
                        .font(t.small)
                        .color(p.text2),
                );
            }
            list
        }
        Ok(_) => small("Choose a schedule to preview its next runs.", p.text3, look),
    };
    rows.push(row_field(
        "sched-editor-schedule",
        "Schedule",
        Some(&format_schedule(&d.cron, &tz)),
        col().w_full().gap(8.0).child(preview_body),
        FieldLayout::Vertical,
        look,
    ));
    let open = ed.advanced_open;
    let mut advanced =
        disclosure::<H>("sched-editor-advanced", "Advanced schedule", open, || EditorAction::ToggleAdvanced, look);
    if open {
        advanced = advanced.child(
            col()
                .mt(12.0)
                .gap(12.0)
                .pl(24.0)
                .child(small(
                    "Keep a custom cron expression only when the repeat controls do not describe the schedule you need. Existing custom schedules are preserved until you change them.",
                    p.text2,
                    look,
                ))
                .child(input_submitting::<H>(
                    "sched-editor-custom-cron",
                    "Custom cron schedule",
                    &ed.custom_cron,
                    cron_access::<H>,
                    "0 9 * * 1-5",
                    (schedule.cadence == ScheduleCadenceKind::Custom && preview.is_err(), false),
                    Focus { focused: ed.focused == Some("cron"), set: cron_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                )),
        );
    }
    let mut folds = col().w_full().child(advanced);
    if d.mode != Some(ScheduledTaskMode::Script) {
        folds = folds.child(precheck_fields::<H>(ed, d, look));
    }
    (rows, Some(folds))
}
pub(super) fn preview_for<H: ScheduledViewHost>(host: &H, d: &ScheduledTaskInput) -> Result<Vec<i64>, String> {
    let tz = d.timezone.clone().unwrap_or_default();
    if d.trigger.clone().flatten().is_some() || d.cron.trim().is_empty() || tz.trim().is_empty() {
        return Ok(Vec::new());
    }
    host.scheduled_preview(&d.cron, &tz)
}

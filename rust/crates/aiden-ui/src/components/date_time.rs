//! `Input type="datetime-local"` and `Input type="time"` as Chromium draws them: a text field with
//! a calendar button that opens a month grid and a clock, and a clock of its own segments (hour,
//! minute, AM or PM). Rune's headless calendar and clock carry the keyboard: arrows move by a day
//! or a week, Page Up and Down by a month, Home and End to the ends of the week, Enter or Space
//! chooses; a clock segment steps with the arrows and takes typed digits.

use aiden_theme::generated::RADII;
use rune::{El, HasPopup, Tx, col, el, icon, row, text};
use rune_headless::{
    CalendarDayState, CalendarNavAction, CalendarNavState, CalendarWeekdayState, DatePicker, DatePickerState,
    HourCycle, SegmentState, TimeField, TimeFieldState, TimeSegment, TimeSeparator, day_key,
};
pub use rune_headless::{DateTimeValue, DateValue, TimeValue};

use super::button::{Button, Size, Variant};
use super::field::hover_border;
use super::overlay::popover;
use crate::focus::FocusExt;
use crate::motion::Motion;
use crate::pal::{Pal, Tone};
use crate::typo::Type;

/// One day's square in the month grid.
const DAY: f32 = 32.0;

/// A clock's segments while they are edited.
#[derive(Clone)]
pub struct Clock(TimeFieldState);

impl Default for Clock {
    fn default() -> Self {
        Self(TimeFieldState::empty())
    }
}

impl Clock {
    pub fn new(value: Option<TimeValue>) -> Self {
        Self(TimeFieldState::new(value))
    }

    pub fn value(&self) -> Option<TimeValue> {
        self.0.value()
    }
}

/// The calendar of a date and time field, kept while it is closed as well: the last segment tells
/// it that focus left after the calendar is gone.
#[derive(Clone)]
pub struct DateTimePicker {
    calendar: DatePickerState,
    clock: Clock,
}

impl Default for DateTimePicker {
    fn default() -> Self {
        Self { calendar: DatePickerState::new(None), clock: Clock::default() }
    }
}

impl DateTimePicker {
    /// Opens on the field's own date and time, else on `fallback` with no day chosen yet.
    pub fn open(value: Option<DateTimeValue>, fallback: DateTimeValue) -> Self {
        let at = value.unwrap_or(fallback);
        Self {
            calendar: DatePickerState::with_focus(value.map(DateTimeValue::date), at.date()),
            clock: Clock::new(Some(at.time())),
        }
    }

    /// The key of the day that takes focus when the calendar of the field `key` opens.
    pub fn first_focus(&self, key: &str) -> String {
        day_key(&calendar_key(key), self.calendar.focused())
    }

    /// The chosen day at the clock's time; `None` until a day is chosen.
    pub fn value(&self) -> Option<DateTimeValue> {
        Some(DateTimeValue::new(self.calendar.selected()?, self.clock.value()?))
    }
}

fn calendar_key(key: &str) -> String {
    format!("{key}-calendar")
}

/// The calendar button's key, which the open calendar hangs from and focus returns to.
pub fn picker_button_key(key: &str) -> String {
    format!("{key}-picker")
}

/// Puts the calendar button at the end of the text field `field` (an
/// [`input`](super::field::input) shell).
pub fn with_calendar_button<S: 'static>(
    field: El,
    key: &str,
    label: &str,
    open: bool,
    toggle: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let button = Button::<S>::new(picker_button_key(key), format!("Choose {label}"))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::CALENDAR)
        .icon_only()
        .expanded(open)
        .on_press(toggle)
        .build(p, t)
        .size(24.0, 24.0)
        .min_h(24.0)
        .has_popup(HasPopup::Dialog);
    field.pr(4.0).gap(4.0).child(button)
}

/// What an open calendar does: where it lives, and what a new date and time, Done or a press
/// outside lead to.
pub struct PickerHandlers<S> {
    pub access: fn(&mut S) -> &mut DateTimePicker,
    pub change: fn(&mut S, DateTimeValue),
    pub dismiss: fn(&mut S, &mut Tx),
}

/// The month grid, the clock and Done, over the field `key`. Days outside `bounds` can't be chosen.
#[allow(clippy::too_many_arguments, reason = "mirrors the native control's attributes one to one")]
pub fn date_time_popover<S: 'static>(
    key: &str,
    label: &str,
    picker: &DateTimePicker,
    today: DateValue,
    bounds: (DateValue, DateValue),
    handlers: PickerHandlers<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let PickerHandlers { access, change, dismiss } = handlers;
    let changed = move |s: &mut S| {
        if let Some(value) = access(s).value() {
            change(s, value);
        }
    };
    let calendar = DatePicker::new(&picker.calendar)
        .key(calendar_key(key))
        .today(today)
        .range(bounds.0..=bounds.1)
        .year_navigation(false)
        .on_edit(move |s: &mut S| &mut access(s).calendar)
        .on_select_tx(move |s: &mut S, _day, _tx| changed(s))
        .on_escape(dismiss)
        .root_container(col().gap(8.0))
        .header_container(row().w_full().items_center().justify_between())
        .render_nav({
            let (p, t) = (*p, *t);
            move |nav| month_button(nav, &p, &t)
        })
        .render_heading({
            let (ink, font) = (p.text, t.strong);
            move |month| el().child(text(month.title()).font(font).color(ink))
        })
        .render_weekday({
            let (ink, font) = (p.text3, t.small);
            move |day| weekday(day).child(text(&day.weekday.short_name()[..2]).font(font).color(ink).a11y_hidden())
        })
        .render_day({
            let (p, t) = (*p, *t);
            move |day| day_cell(day, &p, &t)
        })
        .build();
    let clock = clock_field(
        &format!("{key}-clock"),
        "Time",
        &picker.clock,
        move |s: &mut S| &mut access(s).clock,
        move |s: &mut S, _| changed(s),
        None,
        p,
        t,
    );
    let done = Button::<S>::new(format!("{key}-done"), "Done")
        .variant(Variant::Filled)
        .size(Size::Small)
        .on_press(dismiss)
        .build(p, t);
    let body = col()
        .gap(12.0)
        .child(calendar)
        .child(row().w_full().items_center().justify_between().gap(12.0).child(clock).child(done));
    popover(&format!("{key}-popover"), &picker_button_key(key), body, 12.0, dismiss, m, p).label(label.to_owned())
}

fn month_button(nav: CalendarNavState<'_>, p: &Pal, t: &Type) -> El {
    let glyph = match nav.action {
        CalendarNavAction::PrevYear | CalendarNavAction::PrevMonth => &aiden_icons::lucide::CHEVRON_LEFT,
        CalendarNavAction::NextYear | CalendarNavAction::NextMonth => &aiden_icons::lucide::CHEVRON_RIGHT,
    };
    Button::<()>::new("month", nav.label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .disabled(!nav.active)
        .build(p, t)
}

fn weekday(_day: CalendarWeekdayState) -> El {
    el().size(DAY, 24.0).items_center().justify_center()
}

/// A day: the chosen one on the accent fill, today in the accent's ink, days of the months around
/// it in quiet ink and days out of bounds dimmed.
fn day_cell(day: CalendarDayState, p: &Pal, t: &Type) -> El {
    let ink = if day.selected {
        p.fill_accent.foreground
    } else if day.today {
        p.status(Tone::Accent).ink
    } else if day.day.in_month {
        p.text
    } else {
        p.text3
    };
    let font = if day.today || day.selected { t.small_strong } else { t.small };
    let mut cell = el()
        .size(DAY, DAY)
        .items_center()
        .justify_center()
        .radius(RADII.control)
        .focus_inset(p)
        .child(text(day.day.date.day().to_string()).font(font).color(ink).a11y_hidden());
    if day.selected {
        cell = cell.fill(p.fill_accent.rest);
    } else if day.day_disabled {
        cell = cell.opacity(super::DISABLED_OPACITY);
    } else {
        cell = cell.hover_fill(p.list_hover).press_fill(p.list_selection);
    }
    cell
}

/// `role=group` around hour, minute and AM or PM (`role=spinbutton`), in the text field's box.
#[allow(clippy::too_many_arguments, reason = "mirrors the native control's attributes one to one")]
fn clock_field<S: 'static>(
    key: &str,
    label: &str,
    clock: &Clock,
    access: impl for<'a> Fn(&'a mut S) -> &'a mut Clock + 'static,
    change: impl Fn(&mut S, TimeValue) + 'static,
    trailing: Option<El>,
    p: &Pal,
    t: &Type,
) -> El {
    let shell = row()
        .items_center()
        .h(32.0)
        .px(12.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(p.input)
        .focus_within_flat();
    let (ink, quiet, lit, font) = (p.text, p.text2, p.list_selection, t.button);
    let mut field = TimeField::new(&clock.0)
        .key(key)
        .label(label)
        .hour_cycle(HourCycle::H12)
        .on_edit(move |s: &mut S| &mut access(s).0)
        .on_change(move |s: &mut S, time| {
            if let Some(time) = time {
                change(s, time);
            }
        })
        .container(shell)
        .render_segment(move |segment: SegmentState<'_, TimeSegment>| {
            el().px(2.0)
                .radius(RADII.control / 2.0)
                .no_focus_ring()
                .fill(if segment.active { lit } else { crate::pal::CLEAR })
                .child(
                    text(segment.display.to_owned())
                        .font(font)
                        .color(if segment.placeholder { quiet } else { ink })
                        .unselectable()
                        .a11y_hidden(),
                )
        })
        .render_separator(move |between| match between {
            TimeSeparator::Colon => text(":").font(font).color(ink).unselectable().a11y_hidden(),
            TimeSeparator::Space => el().w(4.0).a11y_hidden(),
        });
    if let Some(trailing) = trailing {
        field = field.trailing(trailing);
    }
    field.build()
}

/// `Input type="time"`: hour, minute and AM or PM, each a segment, and a clock at the end.
/// `change` hears whole times only.
pub fn time_input<S: 'static>(
    key: &str,
    label: &str,
    clock: &Clock,
    access: fn(&mut S) -> &mut Clock,
    change: impl Fn(&mut S, TimeValue) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let face =
        row().grow(1.0).justify_end().child(icon(&aiden_icons::lucide::CLOCK, 16.0).color(p.text2).a11y_hidden());
    clock_field(key, label, clock, access, change, Some(face), p, t).w_full()
}

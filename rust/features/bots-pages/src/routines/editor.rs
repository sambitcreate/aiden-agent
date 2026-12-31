//! The routine editor: a name, a frequency-first schedule, what the Bot should do, and the connector
//! reads the person approves for it (`renderer/main/bots/bot-routine-editor.tsx`).

use std::rc::Rc;

use aiden_bots::proactive::parse_bot_routine_approved_read_action_slice;
use aiden_bots::routine_label::format_bot_routine_label;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, segmented};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, row, text, text_input};

use super::{BotRoutineSchedule, BotRoutinesAction, BotScheduledRoutine};
use crate::ActionCallback;
use crate::panel_fields::{PanelLook, SelectAccess, SelectField, entry, select};

/// Prefilled "Try a daily check-in" draft.
pub const DAILY_CHECKIN_NAME: &str = "Daily check-in";
pub const DAILY_CHECKIN_PROMPT: &str =
    "Check in briefly. Using what you remember about me, highlight anything timely or ask if I need help today.";

/// `BOT_ROUTINE_MAX_MONTH_DAY`: every month has this day.
const MAX_MONTH_DAY: u8 = 28;
const FREQUENCIES: [(&str, &str); 5] =
    [("once", "Once"), ("daily", "Every day"), ("weekdays", "Weekdays"), ("weekly", "Weekly"), ("monthly", "Monthly")];
const WEEKDAYS: [(&str, &str); 7] = [
    ("S", "Sunday"),
    ("M", "Monday"),
    ("T", "Tuesday"),
    ("W", "Wednesday"),
    ("T", "Thursday"),
    ("F", "Friday"),
    ("S", "Saturday"),
];

/// Editor draft for creating or editing a scheduled routine.
#[derive(Debug, Clone)]
pub struct RoutineEditorDraft {
    pub editing_id: Option<String>,
    pub expected_updated_at: Option<i64>,
    pub name: String,
    pub prompt: String,
    /// `once`, `daily`, `weekdays`, `weekly` or `monthly`.
    pub kind: String,
    pub days: Vec<u8>,
    /// The day of the month a monthly routine runs on, as typed.
    pub month_day: String,
    pub time: String,
    pub date: String,
    pub timezone: String,
    /// The connector reads its unattended runs may make, separated by commas.
    pub approved_reads: String,
    /// The saved routine has approved reads, so an empty field takes them away.
    pub had_approved_reads: bool,
    pub error: Option<String>,
}

impl RoutineEditorDraft {
    /// A new routine: every day at 9:00. `today` (`YYYY-MM-DD`) is where a one-time routine starts.
    pub fn blank(timezone: impl Into<String>, today: impl Into<String>) -> Self {
        Self {
            editing_id: None,
            expected_updated_at: None,
            name: String::new(),
            prompt: String::new(),
            kind: "daily".to_owned(),
            days: vec![1], // Weekly starts on Monday.
            month_day: "1".to_owned(),
            time: "09:00".to_owned(),
            date: today.into(),
            timezone: timezone.into(),
            approved_reads: String::new(),
            had_approved_reads: false,
            error: None,
        }
    }

    pub fn daily_checkin(timezone: impl Into<String>, today: impl Into<String>) -> Self {
        Self {
            name: DAILY_CHECKIN_NAME.to_owned(),
            prompt: DAILY_CHECKIN_PROMPT.to_owned(),
            ..Self::blank(timezone, today)
        }
    }

    pub fn from_existing(routine: &BotScheduledRoutine, today: impl Into<String>) -> Self {
        let mut draft = Self {
            editing_id: Some(routine.id.clone()),
            expected_updated_at: Some(routine.updated_at),
            name: routine.name.clone(),
            prompt: routine.prompt.clone(),
            approved_reads: routine.approved_read_actions.join(", "),
            had_approved_reads: !routine.approved_read_actions.is_empty(),
            ..Self::blank(routine.timezone.clone(), today)
        };
        // A routine whose schedule this version can't show starts from the usual one.
        if let Some(schedule) = &routine.schedule {
            let (kind, time) = match schedule {
                BotRoutineSchedule::Once { date, time } => {
                    draft.date.clone_from(date);
                    ("once", time)
                }
                BotRoutineSchedule::Daily { time } => ("daily", time),
                BotRoutineSchedule::Weekdays { time } => ("weekdays", time),
                BotRoutineSchedule::Weekly { days, time } => {
                    draft.days.clone_from(days);
                    ("weekly", time)
                }
                BotRoutineSchedule::Monthly { day, time } => {
                    draft.month_day = day.to_string();
                    ("monthly", time)
                }
            };
            kind.clone_into(&mut draft.kind);
            draft.time.clone_from(time);
        }
        draft
    }

    pub fn toggle_day(&mut self, day: u8) {
        if let Some(pos) = self.days.iter().position(|&d| d == day) {
            self.days.remove(pos);
        } else {
            self.days.push(day);
            self.days.sort_unstable();
        }
    }

    /// The schedule the form describes, or what is missing (`routineScheduleFromForm`).
    pub fn schedule(&self) -> Result<BotRoutineSchedule, &'static str> {
        let time = self.time.trim();
        if !is_clock_time(time) {
            return Err("Choose a time.");
        }
        let (time, date) = (time.to_owned(), self.date.trim());
        Ok(match self.kind.as_str() {
            "once" if !is_date(date) => return Err("Choose a date."),
            "once" => BotRoutineSchedule::Once { date: date.to_owned(), time },
            "weekdays" => BotRoutineSchedule::Weekdays { time },
            "weekly" if self.days.is_empty() => return Err("Choose at least one day."),
            "weekly" => BotRoutineSchedule::Weekly { days: self.days.clone(), time },
            "monthly" => {
                let day = self.month_day.trim().parse().ok().filter(|day| (1..=MAX_MONTH_DAY).contains(day));
                BotRoutineSchedule::Monthly { day: day.ok_or("Choose a day from 1 to 28.")?, time }
            }
            _ => BotRoutineSchedule::Daily { time },
        })
    }

    /// Validates the draft; returns its schedule or the exact user-facing validation message.
    pub fn validate(&self) -> Result<BotRoutineSchedule, &'static str> {
        if self.name.trim().is_empty() {
            return Err("Give the routine a name.");
        }
        if self.prompt.trim().is_empty() {
            return Err("Tell the Bot what to do.");
        }
        self.schedule()
    }

    /// The connector reads the person typed; only ones that read are allowed.
    pub fn approved_read_actions(&self) -> Result<Vec<String>, String> {
        let typed = self.approved_reads.split([',', '\n']).map(str::trim).filter(|entry| !entry.is_empty());
        let typed: Vec<String> = typed.map(str::to_owned).collect();
        Ok(parse_bot_routine_approved_read_action_slice(&typed)?.unwrap_or_default())
    }

    /// When it runs, in words, once the form says when.
    pub fn preview_label(&self) -> Option<String> {
        self.schedule().ok().map(|schedule| format_bot_routine_label(&schedule, None))
    }
}

fn digits(text: &str, len: usize) -> Option<u32> {
    (text.len() == len && text.bytes().all(|byte| byte.is_ascii_digit())).then(|| text.parse().ok()).flatten()
}

fn is_clock_time(text: &str) -> bool {
    text.split_once(':').is_some_and(|(hour, minute)| {
        digits(hour, 2).is_some_and(|hour| hour < 24) && digits(minute, 2).is_some_and(|minute| minute < 60)
    })
}

fn is_date(text: &str) -> bool {
    let mut parts = text.split('-');
    let shape = [4, 2, 2].iter().all(|&len| parts.next().is_some_and(|part| digits(part, len).is_some()));
    shape && parts.next().is_none()
}

/// Rune edit buffers for the scheduled routine editor.
#[derive(Default)]
pub struct RoutineEditorEdits {
    pub name: TextEdit,
    pub prompt: TextEdit,
    pub time: TextEdit,
    pub date: TextEdit,
    pub approved_reads: TextEdit,
}

impl RoutineEditorEdits {
    /// Loads an editor draft into the text buffers.
    pub fn sync(&mut self, editor: Option<&RoutineEditorDraft>) {
        *self = editor.map_or_else(Self::default, |draft| Self {
            name: TextEdit::new(&draft.name),
            prompt: TextEdit::new(&draft.prompt),
            time: TextEdit::new(&draft.time),
            date: TextEdit::new(&draft.date),
            approved_reads: TextEdit::new(&draft.approved_reads),
        });
    }
}

/// One edit made in the routine editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutineEditorChange {
    Name(String),
    Prompt(String),
    Time(String),
    Date(String),
    MonthDay(String),
    ApprovedReads(String),
    Kind(String),
    ToggleDay(u8),
}

/// `BotRoutineEditor` props.
pub struct RoutineEditorProps<'a, S> {
    pub bot_name: &'a str,
    pub draft: &'a RoutineEditorDraft,
    pub edits: (&'a RoutineEditorEdits, fn(&mut S) -> &mut RoutineEditorEdits),
    pub select: SelectAccess<'a, S>,
    pub busy: bool,
    /// The control that gets focus back.
    pub opener: Option<String>,
    pub viewport: (f32, f32),
    pub on_action: ActionCallback<S, BotRoutinesAction>,
    pub on_change: ActionCallback<S, RoutineEditorChange>,
}

/// `BotRoutineEditor`: the dialog over the window.
pub fn bot_routine_editor_dialog<S: 'static>(props: &RoutineEditorProps<'_, S>, look: PanelLook<'_>) -> El {
    let PanelLook { m, p, t } = look;
    let mut state = DialogState::new();
    state.busy = props.busy;
    state.opener.clone_from(&props.opener);
    let press = |action: BotRoutinesAction| {
        let on_action = props.on_action.clone();
        move |s: &mut S, _: &mut Tx| on_action(s, action.clone())
    };
    let button = |key: &str, label: &str, variant: Variant, action: BotRoutinesAction| {
        Button::new(key, label).variant(variant).disabled(props.busy).on_press(press(action)).build(p, t)
    };
    let footer = row()
        .key("re-footer")
        .gap(8.0)
        .child(button("re-cancel", "Cancel", Variant::Filled, BotRoutinesAction::CancelEditor))
        .child(button("re-save", "Save", Variant::Accent, BotRoutinesAction::Save));
    dialog(
        DialogFrame {
            key: "bot-routine-dialog",
            title: if props.draft.editing_id.is_some() { "Edit routine" } else { "Add routine" },
            description: Some(&format!("{} sends you a message on this schedule.", props.bot_name)),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: props.viewport,
        },
        &state,
        Form { props, look }.fields(),
        Some(footer),
        press(BotRoutinesAction::CancelEditor),
        m,
        p,
        t,
    )
}

struct Form<'a, S> {
    props: &'a RoutineEditorProps<'a, S>,
    look: PanelLook<'a>,
}

/// One text field of the form.
struct Field {
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    lines: f32,
    of: fn(&mut RoutineEditorEdits) -> &mut TextEdit,
    change: fn(String) -> RoutineEditorChange,
}

impl<S: 'static> Form<'_, S> {
    fn labelled(&self, key: &str, label: &str, control: El) -> El {
        let label = text(label.to_owned()).font(self.look.t.small_strong_plain).color(self.look.p.text);
        col().key(format!("{key}-field")).w_full().min_w(0.0).gap(6.0).child(label).child(control)
    }

    fn field(&self, field: Field, edit: &TextEdit) -> El {
        let PanelLook { p, t, .. } = self.look;
        let (access, of, change) = (self.props.edits.1, field.of, field.change);
        let on_change = self.props.on_change.clone();
        let mut input = text_input(edit, t.regular)
            .key(field.key)
            .label(field.label)
            .placeholder(field.placeholder.to_owned(), p.text2)
            .caret(p.text, p.list_selection)
            .disabled(self.props.busy)
            .on_edit(move |s: &mut S| of(access(s)))
            .on_input_change(move |s: &mut S, _tx| {
                let typed = of(access(s)).text.clone();
                on_change(s, change(typed));
            });
        if field.lines <= 1.0 {
            input = input.single_line();
        }
        self.labelled(field.key, field.label, entry(input, field.lines, p, t))
    }

    fn weekdays(&self) -> El {
        let PanelLook { p, t, .. } = self.look;
        let mut days = row().w_full().min_w(0.0).flex_wrap().gap(6.0).role("group").label("On");
        for (day, (letter, name)) in (0_u8..).zip(WEEKDAYS) {
            let (pressed, on_change) = (self.props.draft.days.contains(&day), self.props.on_change.clone());
            let button = Button::<S>::new(format!("re-day-{day}"), letter)
                .aria_label(name)
                .size(Size::Small)
                .padding(0.0)
                .variant(Variant::Transparent)
                .tint(if pressed { p.text } else { p.text2 })
                .pressed(pressed)
                .disabled(self.props.busy)
                .on_press(move |s: &mut S, _tx| on_change(s, RoutineEditorChange::ToggleDay(day)))
                .build(p, t)
                .w(28.0)
                .justify_center();
            days = days.child(if pressed { button.fill(p.list_selection) } else { button });
        }
        self.labelled("re-days", "On", days)
    }

    fn month_day(&self) -> El {
        let on_change = self.props.on_change.clone();
        let field = SelectField {
            key: "re-month-day",
            label: "Day of the month",
            value: &self.props.draft.month_day,
            choices: (1..=MAX_MONTH_DAY).map(|day| (day.to_string(), day.to_string())).collect(),
            disabled: self.props.busy,
            ..Default::default()
        };
        let pick = Rc::new(move |s: &mut S, day: &str| on_change(s, RoutineEditorChange::MonthDay(day.to_owned())));
        self.labelled("re-month-day", "Day of the month", select(field, self.props.select, pick, self.look).w_full())
    }

    fn fields(&self) -> El {
        let PanelLook { p, t, .. } = self.look;
        let (draft, edits) = (self.props.draft, self.props.edits.0);
        let small = |words: &str| text(words.to_owned()).font(t.small).w_full().min_w(0.0).wrap();
        let mut form = col().key("bot-routine-editor").w_full().min_w(0.0).gap(16.0);
        if let Some(error) = &draft.error {
            let red = p.status(Tone::Red);
            let words = small(error).font(t.small_strong).color(red.ink);
            let shell = col().key("re-error").role("alert").w_full().padding(12.0).radius(RADII.card).fill(red.surface);
            form = form.child(shell.child(words));
        }
        let name = Field {
            key: "re-name",
            label: "Name",
            placeholder: "Weekly meal prep",
            lines: 1.0,
            of: |edits| &mut edits.name,
            change: RoutineEditorChange::Name,
        };
        let on_kind = self.props.on_change.clone();
        let often = segmented(
            "re-kind",
            "How often",
            &FREQUENCIES.map(|(value, label)| Choice::new(value, label)),
            &draft.kind,
            move |s: &mut S, kind: &str| on_kind(s, RoutineEditorChange::Kind(kind.to_owned())),
            p,
            t,
        );
        form =
            form.child(self.field(name, &edits.name)).child(self.labelled("re-kind", "How often", often.flex_wrap()));
        match draft.kind.as_str() {
            "weekly" => form = form.child(self.weekdays()),
            "once" => {
                let date = Field {
                    key: "re-date",
                    label: "Date",
                    placeholder: "YYYY-MM-DD",
                    lines: 1.0,
                    of: |edits| &mut edits.date,
                    change: RoutineEditorChange::Date,
                };
                form = form.child(self.field(date, &edits.date));
            }
            "monthly" => form = form.child(self.month_day()),
            _ => {}
        }
        let time = Field {
            key: "re-time",
            label: "Time",
            placeholder: "09:00",
            lines: 1.0,
            of: |edits| &mut edits.time,
            change: RoutineEditorChange::Time,
        };
        let prompt = Field {
            key: "re-prompt",
            label: "What should it do?",
            placeholder: "Give me a short brief of today's meetings and deadlines.",
            lines: 3.0,
            of: |edits| &mut edits.prompt,
            change: RoutineEditorChange::Prompt,
        };
        let reads = Field {
            key: "re-approved-reads",
            label: "Pre-approved read-only actions (optional)",
            placeholder: "gmail_fetch_emails, calendar_list_events",
            lines: 1.0,
            of: |edits| &mut edits.approved_reads,
            change: RoutineEditorChange::ApprovedReads,
        };
        let help = "Comma-separated read-only connector action slugs allowed to run unattended on this routine. Cleared automatically if the Bot rewrites the routine prompt.";
        let when = draft.preview_label().map(|when| small(&when).key("re-preview").color(p.text2));
        let delete = draft.editing_id.clone().map(|id| {
            let on_action = self.props.on_action.clone();
            let button = Button::new("re-delete", "Delete routine")
                .icon(&lucide::TRASH_2)
                .size(Size::Small)
                .variant(Variant::Transparent)
                .tint(p.status(Tone::Red).ink)
                .disabled(self.props.busy)
                .on_press(move |s: &mut S, _tx| on_action(s, BotRoutinesAction::Delete(id.clone())));
            row().pt(4.0).child(button.build(p, t))
        });
        form.child(self.field(time, &edits.time))
            .children(when)
            .child(self.field(prompt, &edits.prompt))
            .child(self.field(reads, &edits.approved_reads).child(small(help).color(p.text2)))
            .children(delete)
    }
}

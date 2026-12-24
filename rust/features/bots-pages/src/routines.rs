//! Bot scheduled routines list & editor (`renderer/main/bots/bot-routines.tsx`).

use std::collections::HashSet;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, col, el, row, text, text_input};
use serde::{Deserialize, Serialize};

/// Routine schedule kind (`daily | weekly | once`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotRoutineSchedule {
    Daily { time: String },
    Weekly { days: Vec<u8>, time: String },
    Once { date: String, time: String },
}

/// One scheduled Bot routine (`BotRoutine`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotScheduledRoutine {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub schedule: BotRoutineSchedule,
    pub timezone: String,
    pub label: String,
    pub enabled: bool,
    pub updated_at: i64,
    #[serde(default)]
    pub pending_fire_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overdue_since: Option<i64>,
    /// How its last run ended (`success`, `error`, `skipped` or `no_change`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl BotScheduledRoutine {
    /// `routineHasError`: its last run failed, so "Fix with Aiden" is offered.
    pub fn has_error(&self) -> bool {
        self.last_error.as_ref().is_some_and(|error| !error.is_empty()) || self.last_result.as_deref() == Some("error")
    }
}

const DAY_NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

fn format_hhmm_12h(hhmm: &str) -> String {
    let mut parts = hhmm.split(':');
    let h: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(9);
    let m: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let suffix = if h < 12 { "AM" } else { "PM" };
    let h12 = match h % 12 {
        0 => 12,
        v => v,
    };
    format!("{h12}:{m:02} {suffix}")
}

/// Formats a human-readable preview label for a `BotRoutineSchedule`.
pub fn format_routine_schedule_label(schedule: &BotRoutineSchedule) -> String {
    match schedule {
        BotRoutineSchedule::Daily { time } => format!("Every day at {}", format_hhmm_12h(time)),
        BotRoutineSchedule::Weekly { days, time } => {
            let names: Vec<&str> = days.iter().filter_map(|&d| DAY_NAMES.get(d as usize).copied()).collect();
            let joined = if names.is_empty() { "Monday".to_owned() } else { names.join(", ") };
            format!("Every {joined} at {}", format_hhmm_12h(time))
        }
        BotRoutineSchedule::Once { date, time } => format!("Once on {date} at {}", format_hhmm_12h(time)),
    }
}

/// Prefilled "Try a daily check-in" draft.
pub const DAILY_CHECKIN_NAME: &str = "Daily check-in";
pub const DAILY_CHECKIN_PROMPT: &str =
    "Check in briefly. Using what you remember about me, highlight anything timely or ask if I need help today.";

/// Editor draft for creating or editing a scheduled routine.
#[derive(Debug, Clone)]
pub struct RoutineEditorDraft {
    pub editing_id: Option<String>,
    pub expected_updated_at: Option<i64>,
    pub name: String,
    pub prompt: String,
    /// `"daily" | "weekly" | "once"`
    pub kind: String,
    pub days: Vec<u8>,
    pub time: String,
    pub date: String,
    pub timezone: String,
    pub error: Option<String>,
}

impl RoutineEditorDraft {
    pub fn blank(timezone: impl Into<String>) -> Self {
        Self {
            editing_id: None,
            expected_updated_at: None,
            name: String::new(),
            prompt: String::new(),
            kind: "daily".to_owned(),
            days: vec![1], // Weekly starts on Monday.
            time: "09:00".to_owned(),
            date: "2026-10-30".to_owned(),
            timezone: timezone.into(),
            error: None,
        }
    }

    pub fn daily_checkin(timezone: impl Into<String>) -> Self {
        Self {
            editing_id: None,
            expected_updated_at: None,
            name: DAILY_CHECKIN_NAME.to_owned(),
            prompt: DAILY_CHECKIN_PROMPT.to_owned(),
            kind: "daily".to_owned(),
            days: vec![1],
            time: "09:00".to_owned(),
            date: "2026-10-30".to_owned(),
            timezone: timezone.into(),
            error: None,
        }
    }

    pub fn from_existing(routine: &BotScheduledRoutine) -> Self {
        let (kind, days, time, date) = match &routine.schedule {
            BotRoutineSchedule::Daily { time } => ("daily".to_owned(), vec![1], time.clone(), "2026-10-30".to_owned()),
            BotRoutineSchedule::Weekly { days, time } => {
                ("weekly".to_owned(), days.clone(), time.clone(), "2026-10-30".to_owned())
            }
            BotRoutineSchedule::Once { date, time } => ("once".to_owned(), vec![1], time.clone(), date.clone()),
        };
        Self {
            editing_id: Some(routine.id.clone()),
            expected_updated_at: Some(routine.updated_at),
            name: routine.name.clone(),
            prompt: routine.prompt.clone(),
            kind,
            days,
            time,
            date,
            timezone: routine.timezone.clone(),
            error: None,
        }
    }

    pub fn toggle_day(&mut self, day: u8) {
        if let Some(pos) = self.days.iter().position(|&d| d == day) {
            self.days.remove(pos);
        } else {
            self.days.push(day);
            self.days.sort();
        }
    }

    /// Validates the draft; returns `Ok(BotRoutineSchedule)` or the exact user-facing validation message.
    pub fn validate(&self) -> Result<BotRoutineSchedule, &'static str> {
        if self.name.trim().is_empty() {
            return Err("Give the routine a name.");
        }
        if self.prompt.trim().is_empty() {
            return Err("Tell the Bot what to do.");
        }
        if self.kind == "weekly" && self.days.is_empty() {
            return Err("Choose at least one day.");
        }
        if self.time.trim().is_empty() {
            return Err("Choose a time.");
        }
        Ok(match self.kind.as_str() {
            "weekly" => BotRoutineSchedule::Weekly { days: self.days.clone(), time: self.time.clone() },
            "once" => BotRoutineSchedule::Once { date: self.date.clone(), time: self.time.clone() },
            _ => BotRoutineSchedule::Daily { time: self.time.clone() },
        })
    }

    pub fn preview_label(&self) -> String {
        let sched = match self.kind.as_str() {
            "weekly" => BotRoutineSchedule::Weekly { days: self.days.clone(), time: self.time.clone() },
            "once" => BotRoutineSchedule::Once { date: self.date.clone(), time: self.time.clone() },
            _ => BotRoutineSchedule::Daily { time: self.time.clone() },
        };
        format_routine_schedule_label(&sched)
    }
}

/// Actions emitted by `BotRoutines`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRoutinesAction {
    OpenAdd,
    OpenDailyCheckIn,
    OpenEdit(String),
    Save,
    Delete(String),
    CancelEditor,
    ToggleEnabled {
        id: String,
        enabled: bool,
    },
    /// Sends the Bot a request to find out why this routine failed and repair it.
    FixWithAiden(String),
    RetryLoad,
}

/// Rune edit buffers for the scheduled routine editor.
pub struct RoutineEditorEdits {
    pub name: TextEdit,
    pub prompt: TextEdit,
    pub time: TextEdit,
    pub date: TextEdit,
    pub timezone: TextEdit,
}

impl Default for RoutineEditorEdits {
    fn default() -> Self {
        Self {
            name: TextEdit::default(),
            prompt: TextEdit::default(),
            time: TextEdit::new("09:00"),
            date: TextEdit::new("2026-10-30"),
            timezone: TextEdit::new("UTC"),
        }
    }
}

impl RoutineEditorEdits {
    /// Loads an editor draft into the text buffers.
    pub fn sync(&mut self, editor: Option<&RoutineEditorDraft>) {
        match editor {
            Some(draft) => {
                self.name = TextEdit::new(&draft.name);
                self.prompt = TextEdit::new(&draft.prompt);
                self.time = TextEdit::new(&draft.time);
                self.date = TextEdit::new(&draft.date);
                self.timezone = TextEdit::new(&draft.timezone);
            }
            None => *self = Self::default(),
        }
    }
}

/// One edit made in the routine editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutineEditorChange {
    Name(String),
    Prompt(String),
    Time(String),
    Date(String),
    Timezone(String),
    Kind(String),
    ToggleDay(u8),
}

/// Renders `BotRoutines` with real Rune text inputs for the editor and a Model button per routine.
/// `fixing` holds the routines whose fix request is being sent.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_routines_view_with_edits<S: 'static>(
    bot_name: &str,
    routines: Option<&[BotScheduledRoutine]>,
    load_error: bool,
    fixing: &HashSet<String>,
    editor: Option<&RoutineEditorDraft>,
    edits: &RoutineEditorEdits,
    access: fn(&mut S) -> &mut RoutineEditorEdits,
    on_action: crate::ActionCallback<S, BotRoutinesAction>,
    on_change: crate::ActionCallback<S, RoutineEditorChange>,
    on_models: crate::ActionCallback<S, (String, String)>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("bot-routines-view").gap(10.0);

    if load_error && routines.is_none() {
        let cb = on_action.clone();
        return root.child(
            col()
                .key("bot-routines-load-error")
                .role("alert")
                .gap(8.0)
                .child(
                    text(format!("Aiden couldn’t load {bot_name}’s routines."))
                        .font(t.small)
                        .color(p.status(Tone::Red).ink),
                )
                .child(
                    Button::new("bot-routines-retry", "Try again")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb(s, BotRoutinesAction::RetryLoad))
                        .build(p, t),
                ),
        );
    }

    let cb_add = on_action.clone();
    root = root.child(
        Button::new("bot-routines-add", "Add routine")
            .size(Size::Small)
            .on_press(move |s: &mut S, _tx| cb_add(s, BotRoutinesAction::OpenAdd))
            .build(p, t),
    );

    if let Some(list_data) = routines {
        if list_data.is_empty() {
            let cb_ci = on_action.clone();
            root = root.child(
                Button::new("bot-routines-try-checkin", "Try a daily check-in · Every day at 9:00 AM")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_ci(s, BotRoutinesAction::OpenDailyCheckIn))
                    .build(p, t),
            );
        } else {
            let mut list = col().key("bot-routines-list").role("list").label("Routines").gap(6.0);
            for r in list_data {
                let id_edit = r.id.clone();
                let cb_edit = on_action.clone();
                let id_tog = r.id.clone();
                let next_en = !r.enabled;
                let cb_tog = on_action.clone();
                let id_model = r.id.clone();
                let name_model = r.name.clone();
                let cb_model = on_models.clone();
                let mut item_col = col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        Button::new(format!("routine-btn-{}", r.id), &r.name)
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .on_press(move |s: &mut S, _tx| cb_edit(s, BotRoutinesAction::OpenEdit(id_edit.clone())))
                            .build(p, t),
                    )
                    .child(text(r.label.clone()).font(t.small).color(p.text2).truncate().min_w(0.0));
                if r.pending_fire_count > 0 {
                    item_col = item_col.child(text("Finishing an earlier run").font(t.small).color(p.text2));
                } else if r.overdue_since.is_some() {
                    item_col =
                        item_col.child(text("Overdue since earlier").font(t.small).color(p.status(Tone::Warning).ink));
                }
                if let Some(error) = r.last_error.as_ref().filter(|error| !error.is_empty()) {
                    let error = text(error.clone()).font(t.small).color(p.status(Tone::Red).ink);
                    item_col = item_col.child(error.truncate().min_w(0.0));
                }
                let fix = r.has_error().then(|| {
                    let (id, cb) = (r.id.clone(), on_action.clone());
                    Button::new(format!("routine-fix-{}", r.id), "Fix with Aiden")
                        .aria_label(format!("Fix {} with Aiden", r.name))
                        .size(Size::Small)
                        .disabled(fixing.contains(&r.id))
                        .on_press(move |s: &mut S, _tx| cb(s, BotRoutinesAction::FixWithAiden(id.clone())))
                        .build(p, t)
                });
                list = list.child(
                    row()
                        .key(format!("routine-item-{}", r.id))
                        .role("listitem")
                        .items_center()
                        .gap(8.0)
                        .child(item_col)
                        .children(fix)
                        .child(
                            Button::new(format!("routine-model-{}", r.id), "Model")
                                .aria_label(format!("Model for {}", r.name))
                                .size(Size::Small)
                                .variant(Variant::Transparent)
                                .on_press(move |s: &mut S, _tx| cb_model(s, (id_model.clone(), name_model.clone())))
                                .build(p, t),
                        )
                        .child(switch(
                            &format!("routine-switch-{}", r.id),
                            &format!("Enable {}", r.name),
                            r.enabled,
                            move |s: &mut S| {
                                cb_tog(s, BotRoutinesAction::ToggleEnabled { id: id_tog.clone(), enabled: next_en })
                            },
                            p,
                        )),
                );
            }
            root = root.child(list);
        }
    }

    if let Some(ed) = editor {
        let is_edit = ed.editing_id.is_some();
        let title = if is_edit { "Edit routine" } else { "Add routine" };
        let name_change = on_change.clone();
        let name_input = text_input(&edits.name, t.regular)
            .key("re-name")
            .role("textbox")
            .label("Name")
            .placeholder("Name".to_owned(), p.text2)
            .color(p.text)
            .on_edit(move |s: &mut S| &mut access(s).name)
            .on_input_change(move |s: &mut S, _tx| {
                let value = access(s).name.text.clone();
                name_change(s, RoutineEditorChange::Name(value));
            });
        let prompt_change = on_change.clone();
        let prompt_input = text_input(&edits.prompt, t.regular)
            .key("re-prompt")
            .role("textbox")
            .label("What should it do?")
            .placeholder("What should it do?".to_owned(), p.text2)
            .color(p.text)
            .on_edit(move |s: &mut S| &mut access(s).prompt)
            .on_input_change(move |s: &mut S, _tx| {
                let value = access(s).prompt.text.clone();
                prompt_change(s, RoutineEditorChange::Prompt(value));
            });
        let time_change = on_change.clone();
        let time_input = text_input(&edits.time, t.regular)
            .key("re-time")
            .label("Time")
            .placeholder("09:00".to_owned(), p.text2)
            .color(p.text)
            .on_edit(move |s: &mut S| &mut access(s).time)
            .on_input_change(move |s: &mut S, _tx| {
                let value = access(s).time.text.clone();
                time_change(s, RoutineEditorChange::Time(value));
            });
        let date_change = on_change.clone();
        let date_input = text_input(&edits.date, t.regular)
            .key("re-date")
            .label("Date")
            .placeholder("2026-10-30".to_owned(), p.text2)
            .color(p.text)
            .on_edit(move |s: &mut S| &mut access(s).date)
            .on_input_change(move |s: &mut S, _tx| {
                let value = access(s).date.text.clone();
                date_change(s, RoutineEditorChange::Date(value));
            });
        let tz_change = on_change.clone();
        let tz_input = text_input(&edits.timezone, t.regular)
            .key("re-timezone")
            .label("Time zone")
            .placeholder("UTC".to_owned(), p.text2)
            .color(p.text)
            .on_edit(move |s: &mut S| &mut access(s).timezone)
            .on_input_change(move |s: &mut S, _tx| {
                let value = access(s).timezone.text.clone();
                tz_change(s, RoutineEditorChange::Timezone(value));
            });
        let field_box = |input: El| {
            row()
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .fill(p.input)
                .border(1.0, p.border_field)
                .child(input.w_full().min_w(0.0))
        };
        let mut dlg = crate::with_shadows(
            col()
                .key("bot-routine-editor")
                .role("dialog")
                .label(title)
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .padding(12.0)
                .radius(aiden_theme::generated::RADII.card)
                .fill(p.popover)
                .border(1.0, p.border_field),
            p.elevation.popover,
        )
        .child(field_box(name_input))
        .child(field_box(prompt_input))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .gap(6.0)
                .items_center()
                .child(text("Repeats".to_owned()).font(t.small).color(p.text2))
                .child(kind_option(
                    "re-kind-daily",
                    "Daily",
                    ed.kind == "daily",
                    RoutineEditorChange::Kind("daily".to_owned()),
                    &on_change,
                    p,
                    t,
                ))
                .child(kind_option(
                    "re-kind-weekly",
                    "Weekly",
                    ed.kind == "weekly",
                    RoutineEditorChange::Kind("weekly".to_owned()),
                    &on_change,
                    p,
                    t,
                ))
                .child(kind_option(
                    "re-kind-once",
                    "Once",
                    ed.kind == "once",
                    RoutineEditorChange::Kind("once".to_owned()),
                    &on_change,
                    p,
                    t,
                )),
        );
        if ed.kind == "weekly" {
            let day_names = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
            let mut days_row = row().w_full().min_w(0.0).flex_wrap().gap(4.0);
            for (day, name) in day_names.iter().enumerate() {
                let day = day as u8;
                let active = ed.days.contains(&day);
                let cb = on_change.clone();
                days_row = days_row.child(
                    Button::<S>::new(format!("re-day-{day}"), *name)
                        .size(Size::Small)
                        .variant(if active { Variant::Accent } else { Variant::Transparent })
                        .on_press(move |s: &mut S, _tx| cb(s, RoutineEditorChange::ToggleDay(day)))
                        .build(p, t),
                );
            }
            dlg = dlg.child(days_row);
        }
        dlg = dlg.child(field_box(time_input));
        if ed.kind == "once" {
            dlg = dlg.child(field_box(date_input));
        }
        dlg = dlg.child(field_box(tz_input));
        dlg = dlg.child(text(ed.preview_label()).font(t.small).color(p.text2));
        if let Some(err) = &ed.error {
            dlg = dlg.child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink));
        }
        let cb_save = on_action.clone();
        let cb_cancel = on_action.clone();
        let mut footer = row()
            .gap(8.0)
            .child(
                Button::new("re-cancel", "Cancel")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_cancel(s, BotRoutinesAction::CancelEditor))
                    .build(p, t),
            )
            .child(
                Button::new("re-save", "Save")
                    .size(Size::Small)
                    .variant(Variant::Accent)
                    .on_press(move |s: &mut S, _tx| cb_save(s, BotRoutinesAction::Save))
                    .build(p, t),
            );
        if let Some(id) = &ed.editing_id {
            let del_id = id.clone();
            let cb_del = on_action;
            footer = footer.child(
                Button::new("re-delete", "Delete routine")
                    .size(Size::Small)
                    .variant(Variant::Destructive)
                    .on_press(move |s: &mut S, _tx| cb_del(s, BotRoutinesAction::Delete(del_id.clone())))
                    .build(p, t),
            );
        }
        dlg = dlg.child(footer);
        root = root.child(dlg);
    }

    root
}

fn kind_option<S: 'static>(
    key: &str,
    label: &str,
    checked: bool,
    change: RoutineEditorChange,
    on_change: &crate::ActionCallback<S, RoutineEditorChange>,
    p: &Pal,
    t: &Type,
) -> El {
    let cb = on_change.clone();
    el().key(key)
        .role("radio")
        .label(label)
        .checked(checked)
        .focusable(true)
        .focus_selected(checked)
        .px(8.0)
        .py(4.0)
        .on_press(move |s: &mut S| cb(s, change.clone()))
        .child(text(label.to_owned()).font(t.small).color(p.text))
}

/// Renders `BotRoutines` (`bot-routines.tsx`).
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_routines_view<S: 'static>(
    bot_name: &str,
    routines: Option<&[BotScheduledRoutine]>,
    load_error: bool,
    editor: Option<&RoutineEditorDraft>,
    on_action: crate::ActionCallback<S, BotRoutinesAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("bot-routines-view").gap(10.0);

    if load_error && routines.is_none() {
        let cb = on_action.clone();
        return root.child(
            col()
                .key("bot-routines-load-error")
                .role("alert")
                .gap(8.0)
                .child(
                    text(format!("Aiden couldn’t load {bot_name}’s routines."))
                        .font(t.small)
                        .color(p.status(Tone::Red).ink),
                )
                .child(
                    Button::new("bot-routines-retry", "Try again")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb(s, BotRoutinesAction::RetryLoad))
                        .build(p, t),
                ),
        );
    }

    let cb_add = on_action.clone();
    root = root.child(
        Button::new("bot-routines-add", "Add routine")
            .size(Size::Small)
            .on_press(move |s: &mut S, _tx| cb_add(s, BotRoutinesAction::OpenAdd))
            .build(p, t),
    );

    if let Some(list_data) = routines {
        if list_data.is_empty() {
            let cb_ci = on_action.clone();
            root = root.child(
                Button::new("bot-routines-try-checkin", "Try a daily check-in · Every day at 9:00 AM")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_ci(s, BotRoutinesAction::OpenDailyCheckIn))
                    .build(p, t),
            );
        } else {
            let mut list = col().key("bot-routines-list").role("list").label("Routines").gap(6.0);
            for r in list_data {
                let id_edit = r.id.clone();
                let cb_edit = on_action.clone();
                let id_tog = r.id.clone();
                let next_en = !r.enabled;
                let cb_tog = on_action.clone();
                let mut item_col = col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        Button::new(format!("routine-btn-{}", r.id), &r.name)
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .on_press(move |s: &mut S, _tx| cb_edit(s, BotRoutinesAction::OpenEdit(id_edit.clone())))
                            .build(p, t),
                    )
                    .child(text(r.label.clone()).font(t.small).color(p.text2).truncate().min_w(0.0));
                if r.pending_fire_count > 0 {
                    item_col = item_col.child(text("Finishing an earlier run").font(t.small).color(p.text2));
                } else if r.overdue_since.is_some() {
                    item_col =
                        item_col.child(text("Overdue since earlier").font(t.small).color(p.status(Tone::Warning).ink));
                }
                list = list.child(
                    row()
                        .key(format!("routine-item-{}", r.id))
                        .role("listitem")
                        .items_center()
                        .gap(8.0)
                        .child(item_col)
                        .child(switch(
                            &format!("routine-switch-{}", r.id),
                            &format!("Enable {}", r.name),
                            r.enabled,
                            move |s: &mut S| {
                                cb_tog(s, BotRoutinesAction::ToggleEnabled { id: id_tog.clone(), enabled: next_en })
                            },
                            p,
                        )),
                );
            }
            root = root.child(list);
        }
    }

    if let Some(ed) = editor {
        let is_edit = ed.editing_id.is_some();
        let title = if is_edit { "Edit routine" } else { "Add routine" };
        let mut dlg = col()
            .key("bot-routine-editor")
            .role("dialog")
            .label(title)
            .gap(8.0)
            .child(
                el().key("re-name")
                    .role("textbox")
                    .label("Name")
                    .child(text(ed.name.clone()).font(t.regular).color(p.text)),
            )
            .child(
                el().key("re-prompt")
                    .role("textbox")
                    .label("What should it do?")
                    .child(text(ed.prompt.clone()).font(t.regular).color(p.text)),
            )
            .child(text(ed.preview_label()).font(t.small).color(p.text2));
        if let Some(err) = &ed.error {
            dlg = dlg.child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink));
        }
        let cb_save = on_action.clone();
        let cb_cancel = on_action.clone();
        let mut footer = row()
            .gap(8.0)
            .child(
                Button::new("re-cancel", "Cancel")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_cancel(s, BotRoutinesAction::CancelEditor))
                    .build(p, t),
            )
            .child(
                Button::new("re-save", "Save")
                    .size(Size::Small)
                    .variant(Variant::Accent)
                    .on_press(move |s: &mut S, _tx| cb_save(s, BotRoutinesAction::Save))
                    .build(p, t),
            );
        if let Some(id) = &ed.editing_id {
            let del_id = id.clone();
            let cb_del = on_action;
            footer = footer.child(
                Button::new("re-delete", "Delete routine")
                    .size(Size::Small)
                    .variant(Variant::Destructive)
                    .on_press(move |s: &mut S, _tx| cb_del(s, BotRoutinesAction::Delete(del_id.clone())))
                    .build(p, t),
            );
        }
        dlg = dlg.child(footer);
        root = root.child(dlg);
    }

    root
}

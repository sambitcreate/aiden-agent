//! Bot scheduled routines list & editor (`renderer/main/bots/bot-routines.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};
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
    ToggleEnabled { id: String, enabled: bool },
    RetryLoad,
}

/// Renders `BotRoutines` (`bot-routines.tsx`).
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
                    .child(
                        Button::new(format!("routine-btn-{}", r.id), &r.name)
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .on_press(move |s: &mut S, _tx| cb_edit(s, BotRoutinesAction::OpenEdit(id_edit.clone())))
                            .build(p, t),
                    )
                    .child(text(r.label.clone()).font(t.small).color(p.text2));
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

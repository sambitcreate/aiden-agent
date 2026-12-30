//! Bot scheduled routines list & editor (`renderer/main/bots/bot-routines.tsx`).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};
use serde::{Deserialize, Serialize};

pub use aiden_bots::scheduled_routines::BotRoutineSchedule;

mod editor;
pub use editor::{
    DAILY_CHECKIN_NAME, DAILY_CHECKIN_PROMPT, RoutineEditorChange, RoutineEditorDraft, RoutineEditorEdits,
};

/// One scheduled Bot routine (`BotRoutine`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotScheduledRoutine {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    /// `None` when its saved schedule can't be read; the row then says "Needs attention".
    #[serde(default)]
    pub schedule: Option<BotRoutineSchedule>,
    pub timezone: String,
    pub label: String,
    pub enabled: bool,
    pub updated_at: i64,
    /// Its place among the Bot's routines and wake-ups, oldest first.
    #[serde(default)]
    pub order: usize,
    #[serde(default)]
    pub pending_fire_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overdue_since: Option<i64>,
    /// The connector reads the person approved for its unattended runs.
    #[serde(default)]
    pub approved_read_actions: Vec<String>,
    /// How its last run ended (`success`, `error`, `skipped` or `no_change`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl BotScheduledRoutine {
    /// `routineHasError`: its last run failed, so "Fix with Aiden" is offered.
    pub fn has_error(&self) -> bool {
        has_error(self.last_error.as_deref(), self.last_result.as_deref())
    }
}

pub(crate) fn has_error(last_error: Option<&str>, last_result: Option<&str>) -> bool {
    last_error.is_some_and(|error| !error.is_empty()) || last_result == Some("error")
}

/// `BotRoutineEnableSwitch`: on or off as the person last chose. `toggling` holds the choices still
/// being saved; until one is, its switch takes no other.
pub(crate) fn enable_switch<S: 'static>(
    key: &str,
    routine: &BotScheduledRoutine,
    toggling: &HashMap<String, bool>,
    on_toggle: crate::ActionCallback<S, (String, bool)>,
    p: &Pal,
) -> El {
    let choice = toggling.get(&routine.id);
    let on = choice.copied().unwrap_or(routine.enabled);
    let id = routine.id.clone();
    let key = format!("{key}-{}", routine.id);
    let made =
        switch(&key, &format!("Enable {}", routine.name), on, move |s: &mut S| on_toggle(s, (id.clone(), !on)), p);
    if choice.is_some() { made.disabled(true).opacity(DISABLED_OPACITY) } else { made }
}

/// "Fix with Aiden" on a failed routine or wake-up.
pub(crate) fn fix_button<S: 'static>(
    id: &str,
    name: &str,
    fixing: bool,
    on_fix: crate::ActionCallback<S, String>,
    p: &Pal,
    t: &Type,
) -> El {
    let routine = id.to_owned();
    Button::new(format!("routine-fix-{id}"), "Fix with Aiden")
        .aria_label(format!("Fix {name} with Aiden"))
        .size(Size::Small)
        .disabled(fixing)
        .on_press(move |s: &mut S, _tx| on_fix(s, routine.clone()))
        .build(p, t)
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
    /// Stops what this routine does now.
    Stop(String),
    /// Sends the Bot a request to find out why this routine failed and repair it.
    FixWithAiden(String),
    RetryLoad,
}

/// Renders `BotRoutines` with real Rune text inputs for the editor and a Model button per routine.
/// `fixing` holds the routines whose fix request is being sent. `more_below` says that wake-ups are
/// listed under this view, so an empty list here is not the Bot's first routine. `running` holds the
/// routines that run now, and whether a Stop for each is on its way.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_routines_view_with_edits<S: 'static>(
    bot_name: &str,
    routines: Option<&[BotScheduledRoutine]>,
    more_below: bool,
    load_error: bool,
    fixing: &HashSet<String>,
    running: &HashMap<String, bool>,
    toggling: &HashMap<String, bool>,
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
        if list_data.is_empty() && !more_below {
            let cb_ci = on_action.clone();
            root = root.child(
                Button::new("bot-routines-try-checkin", "Try a daily check-in · Every day at 9:00 AM")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_ci(s, BotRoutinesAction::OpenDailyCheckIn))
                    .build(p, t),
            );
        } else if !list_data.is_empty() {
            let mut list = col().key("bot-routines-list").role("list").label("Routines").gap(6.0);
            let toggle = {
                let cb = on_action.clone();
                Rc::new(move |s: &mut S, (id, enabled)| cb(s, BotRoutinesAction::ToggleEnabled { id, enabled }))
            };
            for r in list_data {
                let id_edit = r.id.clone();
                let cb_edit = on_action.clone();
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
                            .disabled(toggling.contains_key(&r.id))
                            .on_press(move |s: &mut S, _tx| cb_edit(s, BotRoutinesAction::OpenEdit(id_edit.clone())))
                            .build(p, t),
                    )
                    .child(text(r.label.clone()).font(t.small).color(p.text2).truncate().min_w(0.0));
                let stopping = running.get(&r.id).copied();
                if stopping.is_some() {
                    item_col = item_col.child(text("Running").key("running").font(t.small).color(p.text));
                } else if r.pending_fire_count > 0 {
                    item_col =
                        item_col.child(text("Finishing an earlier run").key("pending").font(t.small).color(p.text2));
                } else if r.overdue_since.is_some() {
                    item_col = item_col.child(
                        text("Overdue since earlier").key("overdue").font(t.small).color(p.status(Tone::Warning).ink),
                    );
                }
                if let Some(error) = r.last_error.as_ref().filter(|error| !error.is_empty()) {
                    let error = text(error.clone()).font(t.small).color(p.status(Tone::Red).ink);
                    item_col = item_col.child(error.truncate().min_w(0.0));
                }
                let stop = stopping.map(|stopping| {
                    let (cb, id) = (on_action.clone(), r.id.clone());
                    Button::new(format!("routine-stop-{id}"), if stopping { "Stopping…" } else { "Stop" })
                        .aria_label(format!("Stop {}", r.name))
                        .size(Size::Small)
                        .disabled(stopping)
                        .on_press(move |s: &mut S, _tx| cb(s, BotRoutinesAction::Stop(id.clone())))
                        .build(p, t)
                });
                let fix = r.has_error().then(|| {
                    let cb = on_action.clone();
                    let on_fix = Rc::new(move |s: &mut S, id: String| cb(s, BotRoutinesAction::FixWithAiden(id)));
                    fix_button(&r.id, &r.name, fixing.contains(&r.id), on_fix, p, t)
                });
                list = list.child(
                    row()
                        .key(format!("routine-item-{}", r.id))
                        .role("listitem")
                        .items_center()
                        .gap(8.0)
                        .child(item_col)
                        .children(stop)
                        .children(fix)
                        .child(
                            Button::new(format!("routine-model-{}", r.id), "Model")
                                .aria_label(format!("Model for {}", r.name))
                                .size(Size::Small)
                                .variant(Variant::Transparent)
                                .on_press(move |s: &mut S, _tx| cb_model(s, (id_model.clone(), name_model.clone())))
                                .build(p, t),
                        )
                        .child(enable_switch("routine-switch", r, toggling, toggle.clone(), p)),
                );
            }
            root = root.child(list);
        }
    }

    if let Some(draft) = editor {
        root = root.child(editor::Form { edits, access, on_change, p, t }.view(draft, &on_action));
    }

    root
}

/// The routine editor in parts, for a dialog over the panel's overview: its title, its fields and
/// its buttons.
pub fn bot_routine_editor_parts<S: 'static>(
    draft: &RoutineEditorDraft,
    edits: &RoutineEditorEdits,
    access: fn(&mut S) -> &mut RoutineEditorEdits,
    on_action: &crate::ActionCallback<S, BotRoutinesAction>,
    on_change: crate::ActionCallback<S, RoutineEditorChange>,
    p: &Pal,
    t: &Type,
) -> (&'static str, El, El) {
    let form = editor::Form { edits, access, on_change, p, t };
    (editor::title(draft), form.fields(draft), editor::footer(draft, on_action, p, t))
}

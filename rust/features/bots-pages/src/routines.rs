//! Bot scheduled routines list & editor (`renderer/main/bots/bot-routines.tsx`).

use std::collections::HashMap;

use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size};
use aiden_ui::components::controls::switch;
use aiden_ui::{Pal, Type};
use rune::El;
use serde::{Deserialize, Serialize};

pub use aiden_bots::scheduled_routines::BotRoutineSchedule;

mod editor;
mod list;
pub use editor::{
    DAILY_CHECKIN_NAME, DAILY_CHECKIN_PROMPT, RoutineEditorChange, RoutineEditorDraft, RoutineEditorEdits,
    RoutineEditorProps, bot_routine_editor_dialog,
};
pub(crate) use list::model_button;
pub use list::{BotRoutinesHandlers, BotRoutinesProps, bot_routines_view};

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

//! The Bot's routines and the wake-ups it set for itself: one card, one row each, and
//! "Add routine" (`BotRoutines`, `renderer/main/bots/bot-routines.tsx:350-608`).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_bots::routine_label::format_bot_routine_label;
use aiden_icons::{Icon, lucide};
use aiden_theme::generated::SETTINGS;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, icon, row, text};

use super::{BotRoutineSchedule, BotRoutinesAction, BotScheduledRoutine, enable_switch, fix_button};
use crate::ActionCallback;
use crate::activity_log::format_bot_local_date_time;
use crate::panel_fields::{failure, group, loading_row};
use crate::panel_overview::BotOverviewRoutines;
use crate::wake_ups::{BotWakeUpRoutine, bot_wake_up_when};

/// "Add routine": the row that is always there, so the keyboard goes to it when another row leaves.
const ADD_KEY: &str = "bot-routines-add";

/// `BotRoutines` props.
pub struct BotRoutinesProps<'a> {
    pub bot_name: &'a str,
    pub routines: BotOverviewRoutines<'a>,
    /// The routines and wake-ups whose fix request is being sent.
    pub fixing: &'a HashSet<String>,
    /// The routines that run now, and whether a Stop for each is on its way.
    pub running: &'a HashMap<String, bool>,
    pub now: i64,
    /// The clock on the person's wall, in milliseconds.
    pub to_local: &'a dyn Fn(i64) -> i64,
}

/// What the rows report.
pub struct BotRoutinesHandlers<S> {
    pub on_action: ActionCallback<S, BotRoutinesAction>,
    /// "Model": the routine's id and name.
    pub on_model: ActionCallback<S, (String, String)>,
    pub on_cancel_wake_up: ActionCallback<S, String>,
}

/// The "Scheduled" card.
pub fn bot_routines_view<S: 'static>(
    props: &BotRoutinesProps<'_>,
    handlers: &BotRoutinesHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let act = &handlers.on_action;
    let mut rows = match props.routines {
        BotOverviewRoutines::Loading => vec![loading_row("bot-routines-loading", "Loading routines", p)],
        BotOverviewRoutines::Failed => vec![failed(props.bot_name, act, p, t)],
        BotOverviewRoutines::Ready { routines: [], wake_ups: [], .. } => vec![
            col().w_full().min_w(0.0).px(SETTINGS.row_inset).py(12.0).child(
                text(format!("No routines yet. A routine has {} check in on a schedule.", props.bot_name))
                    .key("bot-routines-none")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            ),
            suggestion(act, p, t),
        ],
        BotOverviewRoutines::Ready { routines, wake_ups, toggling } => {
            // One list, oldest first, whoever set each (`scheduled-bot-routines.ts:1187`).
            let mut rows: Vec<(usize, El)> = routines
                .iter()
                .map(|routine| (routine.order, routine_row(routine, toggling, props, handlers, p, t)))
                .chain(wake_ups.iter().map(|wake_up| (wake_up.order, wake_up_row(wake_up, props, handlers, p, t))))
                .collect();
            rows.sort_by_key(|(order, _)| *order);
            let rows = rows.into_iter().map(|(_, row)| row).collect();
            vec![
                col()
                    .key("bot-routines-list")
                    .role("list")
                    .label("Routines")
                    .w_full()
                    .children(aiden_ui::components::settings::field_rows(rows, p)),
            ]
        }
    };
    let add = act.clone();
    rows.push(
        press_row(ADD_KEY, "Add routine", move |s: &mut S, _| add(s, BotRoutinesAction::OpenAdd), p)
            .child(lead(&lucide::PLUS, p))
            .child(text("Add routine").font(t.regular).color(p.text).a11y_hidden()),
    );
    col().key("bot-routines-view").w_full().child(group("bot-routines", "Scheduled", None, rows, p, t).mb(20.0))
}

/// `FieldRowButton` with `min-h-0`.
fn press_row<S: 'static>(key: &str, label: &str, press: impl Fn(&mut S, &mut Tx) + 'static, p: &Pal) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(12.0)
        .px(SETTINGS.row_inset)
        .py(12.0)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .focus_inset(p)
        .on_press(press)
        .press_on_return()
}

fn lead(glyph: &'static Icon, p: &Pal) -> El {
    icon(glyph, 16.0).color(p.text2).a11y_hidden()
}

fn title(words: &str, p: &Pal, t: &Type) -> El {
    text(words.to_owned()).font(t.strong).color(p.text).truncate().min_w(0.0)
}

fn below(words: impl Into<String>, ink: rune::Color, t: &Type) -> El {
    text(words.into()).font(t.small).color(ink).mt(2.0).min_w(0.0)
}

fn failed<S: 'static>(bot_name: &str, act: &ActionCallback<S, BotRoutinesAction>, p: &Pal, t: &Type) -> El {
    let act = act.clone();
    let retry = Button::new("bot-routines-retry", "Try again")
        .size(Size::Small)
        .icon(&lucide::ROTATE_CCW)
        // The button leaves with the message.
        .on_press(move |s: &mut S, tx| {
            act(s, BotRoutinesAction::RetryLoad);
            tx.return_focus(ADD_KEY, false);
        })
        .build(p, t);
    let words = format!("Aiden couldn’t load {bot_name}’s routines.");
    col().w_full().padding(12.0).child(failure("bot-routines-load-error", words, retry, p, t))
}

fn suggestion<S: 'static>(act: &ActionCallback<S, BotRoutinesAction>, p: &Pal, t: &Type) -> El {
    let (act, when) =
        (act.clone(), format_bot_routine_label(&BotRoutineSchedule::Daily { time: "09:00".to_owned() }, None));
    press_row(
        "bot-routines-try-checkin",
        "Try a daily check-in",
        move |s: &mut S, _| act(s, BotRoutinesAction::OpenDailyCheckIn),
        p,
    )
    .description(when.clone())
    .child(lead(&lucide::CALENDAR_CLOCK, p))
    .child(col().grow(1.0).w(0.0).min_w(0.0).child(title("Try a daily check-in", p, t)).child(below(when, p.text2, t)))
    .child(icon(&lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden())
}

/// A row's failure, and "Fix with Aiden".
fn error_line(error: Option<&str>, p: &Pal, t: &Type) -> Option<El> {
    let error = error.filter(|error| !error.is_empty())?;
    Some(below(error, p.status(Tone::Red).ink, t).truncate())
}

fn fix<S: 'static>(
    id: &str,
    name: &str,
    props: &BotRoutinesProps<'_>,
    act: &ActionCallback<S, BotRoutinesAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let act = act.clone();
    let on_fix = Rc::new(move |s: &mut S, id: String| act(s, BotRoutinesAction::FixWithAiden(id)));
    fix_button(id, name, props.fixing.contains(id), on_fix, p, t)
}

/// `BotRoutineRowSummary` in its row, with Stop, Fix with Aiden, Model and the switch after it.
fn routine_row<S: 'static>(
    routine: &BotScheduledRoutine,
    toggling: &HashMap<String, bool>,
    props: &BotRoutinesProps<'_>,
    handlers: &BotRoutinesHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let act = &handlers.on_action;
    let warning = p.status(Tone::Warning).ink;
    let stopping = props.running.get(&routine.id).copied();
    let state = if stopping.is_some() {
        Some(("Running".to_owned(), p.text))
    } else if routine.pending_fire_count > 0 {
        Some(("Finishing an earlier run".to_owned(), warning))
    } else {
        let since = |at| format!("Overdue since {}", format_bot_local_date_time((props.to_local)(at)));
        routine.overdue_since.map(|at| (since(at), warning))
    };
    let described = match &state {
        Some((state, _)) => format!("{}. {state}", routine.label),
        None => routine.label.clone(),
    };
    let copy = col()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .child(title(&routine.name, p, t))
        .child(below(routine.label.clone(), p.text2, t).truncate())
        .children(state.map(|(state, ink)| below(state, ink, t).wrap()))
        .children(error_line(routine.last_error.as_deref(), p, t));
    let (edit, id) = (act.clone(), routine.id.clone());
    let mut open = press_row(
        &format!("routine-btn-{}", routine.id),
        &routine.name,
        move |s: &mut S, _| edit(s, BotRoutinesAction::OpenEdit(id.clone())),
        p,
    )
    .description(described)
    .w(0.0)
    .grow(1.0)
    .pr(8.0)
    .child(lead(&lucide::CLOCK, p))
    .child(copy);
    if toggling.contains_key(&routine.id) {
        open = open.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let stop = stopping.map(|stopping| {
        let (act, id) = (act.clone(), routine.id.clone());
        Button::new(format!("routine-stop-{id}"), if stopping { "Stopping…" } else { "Stop" })
            .aria_label(format!("Stop {}", routine.name))
            .size(Size::Small)
            .disabled(stopping)
            .on_press(move |s: &mut S, _tx| act(s, BotRoutinesAction::Stop(id.clone())))
            .build(p, t)
    });
    let toggle = act.clone();
    let toggle = Rc::new(move |s: &mut S, (id, enabled)| toggle(s, BotRoutinesAction::ToggleEnabled { id, enabled }));
    let controls = row()
        .items_center()
        .gap(4.0)
        .pr(12.0)
        .children(stop)
        .children(routine.has_error().then(|| fix(&routine.id, &routine.name, props, act, p, t)))
        .child(model_button(
            format!("routine-model-{}", routine.id),
            &routine.id,
            &routine.name,
            &handlers.on_model,
            p,
            t,
        ))
        .child(enable_switch("routine-switch", routine, toggling, toggle, p));
    row()
        .key(format!("routine-item-{}", routine.id))
        .role("listitem")
        .w_full()
        .min_w(0.0)
        .items_center()
        .child(open)
        .child(controls)
}

/// `BotRoutineModelButton`.
pub(crate) fn model_button<S: 'static>(
    key: String,
    id: &str,
    name: &str,
    on_model: &ActionCallback<S, (String, String)>,
    p: &Pal,
    t: &Type,
) -> El {
    let (on_model, of) = (on_model.clone(), (id.to_owned(), name.to_owned()));
    Button::new(key, "Model")
        .aria_label(format!("Model for {name}"))
        .size(Size::Small)
        .variant(Variant::Transparent)
        .on_press(move |s: &mut S, _tx| on_model(s, of.clone()))
        .build(p, t)
}

/// `BotWakeUpRow`: the note, when it fires, and Cancel.
fn wake_up_row<S: 'static>(
    wake_up: &BotWakeUpRoutine,
    props: &BotRoutinesProps<'_>,
    handlers: &BotRoutinesHandlers<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let when =
        wake_up.next_run_at.map(|at| text(bot_wake_up_when(at, props.now)).font(t.regular).color(p.text2).nowrap());
    let copy = col()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .child(row().min_w(0.0).gap(4.0).child(title(&wake_up.name, p, t)).children(when))
        .child(below(wake_up.prompt.clone(), p.text2, t).truncate())
        .children(error_line(wake_up.last_error.as_deref(), p, t));
    let cancel = wake_up.can_cancel().then(|| {
        let (cancel, id) = (handlers.on_cancel_wake_up.clone(), wake_up.id.clone());
        Button::new(format!("wakeup-cancel-{}", wake_up.id), "Cancel")
            .size(Size::Small)
            .on_press(move |s: &mut S, tx| {
                // The row goes with the press, so focus moves to the list's own button.
                tx.focus(ADD_KEY, true);
                cancel(s, id.clone());
            })
            .build(p, t)
    });
    row()
        .key(format!("wakeup-row-{}", wake_up.id))
        .role("listitem")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(12.0)
        .px(SETTINGS.row_inset)
        .py(12.0)
        .child(lead(&lucide::ALARM_CLOCK, p))
        .child(copy)
        .children(wake_up.has_error().then(|| fix(&wake_up.id, &wake_up.name, props, &handlers.on_action, p, t)))
        .children(cancel)
}

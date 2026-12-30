//! What a Bot's chat shows of its routines, each of which runs in its own conversation: the ones that
//! run now (`BotActiveRoutinesLine` in `renderer/main/bots/bot-status-line.tsx`) and what each did
//! (the `routine_report` card of `renderer/main/bots/bot-chat-pane.tsx`).

use aiden_ui::ShapeExt as _;
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{ActivityMark, MarkProps, view as activity_mark_view};
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::notice_card::{NoticeCard, NoticeTone, notice_card};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, TextStyle, col, row, text};

use crate::chat_pane::BotActiveRoutine;
use crate::turns::BotRoutineReportEntry;

/// "Running routines": one pill a routine, each with its own Stop. `stopping` says which Stops are on
/// their way.
pub fn running_routines_line<S: 'static>(
    routines: &[BotActiveRoutine],
    stopping: impl Fn(&str) -> bool,
    on_stop: crate::ActionCallback<S, String>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if routines.is_empty() {
        return None;
    }
    let mut line = row()
        .key("bcp-running-routines")
        .role("status")
        .label("Running routines")
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .py(4.0);
    for routine in routines {
        let name = if routine.name.is_empty() { "Routine" } else { routine.name.as_str() };
        let mark = MarkProps { mark: ActivityMark::HelixCalm, size: 14.0, active: true, level: None };
        line = line.child(
            row()
                .key(format!("bcp-running-{}", routine.routine_id))
                .min_w(0.0)
                .max_w_full()
                .items_center()
                .gap(6.0)
                .radius(RADII.pill)
                .fill(p.well)
                .px(10.0)
                .py(4.0)
                .child(activity_mark_view(mark, p.text, false, 0.0))
                .child(text(name.to_owned()).font(t.small).color(p.text2).truncate().min_w(0.0))
                .child(stop(&routine.routine_id, name, stopping(&routine.routine_id), Rc::clone(&on_stop), p, t)),
        );
    }
    Some(line)
}

/// The plain text button in a pill: a control of full height would make the line as tall as a card.
fn stop<S: 'static>(
    routine_id: &str,
    name: &str,
    stopping: bool,
    on_stop: crate::ActionCallback<S, String>,
    p: &Pal,
    t: &Type,
) -> El {
    let id = routine_id.to_owned();
    let stop = text(if stopping { "Stopping…" } else { "Stop" })
        .key(format!("bcp-running-stop-{routine_id}"))
        .role("button")
        .label(format!("Stop {name}"))
        .font(TextStyle { weight: 500.0, ..t.small })
        .color(p.text)
        .px(2.0)
        .button_shape()
        .focusable(!stopping);
    if stopping {
        return stop.opacity(DISABLED_OPACITY).disabled(true);
    }
    stop.hover_fill(p.list_hover).on_press(move |s: &mut S| on_stop(s, id.clone())).press_on_return()
}

/// "Routine report: <name>": what the routine did, and which tools failed without a word about it.
pub fn routine_report_card(id: &str, report: &BotRoutineReportEntry, actions: Vec<El>, p: &Pal, t: &Type) -> El {
    let warning = report.unverified_claim();
    let (glyph, tone) = match warning {
        Some(_) => (&lucide::CIRCLE_ALERT, NoticeTone::Warning),
        None => (&lucide::CLOCK, NoticeTone::Neutral),
    };
    let mut body =
        col().min_w(0.0).gap(4.0).child(text(report.text.clone()).font(t.small).color(p.text2).wrap().min_w(0.0));
    if let Some(warning) = warning {
        body = body.child(text(warning).font(t.small).color(p.status(Tone::Warning).ink).wrap().min_w(0.0));
    }
    let name = report.routine_name.clone();
    let card = NoticeCard::new(format!("bcp-routine-report-{id}"), format!("Routine report: {name}"), name)
        .icon(glyph, tone)
        .body(body)
        .actions(actions);
    notice_card(card, p, t)
}

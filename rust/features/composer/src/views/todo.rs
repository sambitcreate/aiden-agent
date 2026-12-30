//! `TodoPanel` (`todo-panel.tsx`): the floating tasks chip above the composer and its card.

use aiden_composer_core::todo::{TodoSnapshotView, TodoTaskView, TodoUnavailableReason, TodoViewStatus};
use aiden_icons::lucide;
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::overlay::hover_card;
use aiden_ui::{Motion, Pal, ShapeExt, Type};
use rune::{El, LiveRegion, Tx, col, el, icon, row, text};

use super::{shadows, sr_only};
use crate::ComposerHost;
use crate::format::{progress_announcement, task_status_text};

const CHIP_KEY: &str = "todo-chip";

fn status_region(text_: String) -> El {
    sr_only(text(text_)).key("todo-status").role("status").live_region(LiveRegion::Polite)
}

fn chip<H: ComposerHost + 'static>(label: String, content: El, p: &Pal) -> El {
    shadows(
        row()
            .key(CHIP_KEY)
            .role("button")
            .label(label)
            .focusable(true)
            .items_center()
            .gap(8.0)
            .min_h(36.0)
            .px(14.0)
            .circle()
            .fill(p.popover)
            .on_hover_change(|h: &mut H, inside: bool, _tx: &mut Tx| h.composer_mut().todo_open = inside)
            .on_focus_change(|h: &mut H, focused: bool, _tx: &mut Tx| h.composer_mut().todo_open = focused)
            .child(content),
        p.elevation.popover,
    )
}

/// The tasks chip, its live announcement and (while hovered or focused) the tracked task list.
/// Storage-disabled tracking and empty plans show nothing; a finished plan keeps only its
/// announcement. `active` is false when the chat is idle so stale in-progress tasks freeze on
/// their still pose (`#1093` UI-29).
pub fn todo_panel<H: ComposerHost + 'static>(
    snapshot: Option<&TodoSnapshotView>,
    open: bool,
    active: bool,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(snapshot) = snapshot else { return el() };
    let row_ = || row().key("todo-floating-row").w_full().justify_center();
    if !snapshot.ready {
        if snapshot.unavailable_reason == Some(TodoUnavailableReason::StorageNotEnabled) {
            return el();
        }
        let title = "Task tracking unavailable";
        let explanation = "Aiden could not verify this chat’s private task state, so it will not display or update an older snapshot.";
        let mut out = row_().child(status_region(format!("{title}. {explanation}"))).child(chip::<H>(
            format!("{title}. Focus or hover for details."),
            row()
                .items_center()
                .gap(8.0)
                .child(icon(&lucide::LOCK_KEYHOLE, 14.0).color(p.text3))
                .child(text("Tasks unavailable").font(t.small).color(p.text2).truncate()),
            p,
        ));
        if open {
            out = out.child(hover_card(
                "todo-card",
                CHIP_KEY,
                col()
                    .gap(4.0)
                    .child(text(title).font(t.small_strong_plain).color(p.text))
                    .child(text(explanation).font(t.small).color(p.text2).wrap()),
                m,
                p,
            ));
        }
        return out;
    }
    let tasks: Vec<&TodoTaskView> = snapshot.tasks.iter().filter(|t| t.status != TodoViewStatus::Deleted).collect();
    if tasks.is_empty() {
        return el();
    }
    let completed = tasks.iter().filter(|t| t.status == TodoViewStatus::Completed).count();
    let current = tasks.iter().copied().find(|t| t.status == TodoViewStatus::InProgress);
    let announcement = progress_announcement(completed, tasks.len(), current);
    if completed == tasks.len() {
        return row_().child(status_region(announcement));
    }
    let step = current.and_then(|c| tasks.iter().position(|t| t.id == c.id)).map_or(completed + 1, |i| i + 1);
    let detail = current
        .and_then(|c| c.active_form.clone().filter(|s| !s.is_empty()).or_else(|| Some(c.subject.clone())))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{} remaining", tasks.len() - completed));
    let chip_icon = if current.is_some() {
        el().key(if active { "todo-mark-active" } else { "todo-mark-paused" }).a11y_hidden().child(activity_mark::view(
            MarkProps { mark: ActivityMark::QuadShuffle, size: 16.0, active, level: None },
            p.accent_text,
            m.reduced,
            0.0,
        ))
    } else {
        icon(&lucide::LIST_CHECKS, 16.0).color(p.accent_text)
    };
    let mut out = row_().child(status_region(announcement)).child(chip::<H>(
        format!("Tasks: step {step} of {}. {detail}. Focus or hover for full details.", tasks.len()),
        row()
            .items_center()
            .gap(8.0)
            .child(chip_icon)
            .child(text(format!("Step {step} / {}", tasks.len())).font(t.small_strong).color(p.text).nowrap())
            .child(text("·").a11y_hidden().font(t.small).color(p.text3))
            .child(text(detail).font(t.small).color(p.text2).truncate().min_w(0.0)),
        p,
    ));
    if open {
        out = out.child(hover_card("todo-card", CHIP_KEY, task_list(snapshot, &tasks, active, m, p, t), m, p));
    }
    out
}

fn task_list(snapshot: &TodoSnapshotView, tasks: &[&TodoTaskView], active: bool, m: &Motion, p: &Pal, t: &Type) -> El {
    let mut list = col().key("todo-list").role("list").label("Tracked tasks").gap(2.0).max_h(416.0);
    for task in tasks {
        let deps: Vec<u64> = task
            .blocked_by
            .clone()
            .unwrap_or_default()
            .into_iter()
            .filter(|id| {
                snapshot.tasks.iter().find(|t| t.id == *id).is_none_or(|t| t.status != TodoViewStatus::Completed)
            })
            .collect();
        let leading = match task.status {
            TodoViewStatus::Completed => icon(&lucide::CHECK, 14.0).color(p.text3),
            TodoViewStatus::InProgress => el()
                .key(format!("todo-task-mark-{}-{}", task.id, if active { "active" } else { "paused" }))
                .a11y_hidden()
                .child(activity_mark::view(
                    MarkProps { mark: ActivityMark::QuadShuffle, size: 14.0, active, level: None },
                    p.accent_text,
                    m.reduced,
                    0.0,
                )),
            _ => icon(&lucide::CIRCLE, 14.0).color(p.text3),
        };
        let mut item = col().child(
            row()
                .items_center()
                .gap(8.0)
                .child(leading)
                .child(text(task.subject.clone()).font(t.small).color(p.text).wrap()),
        );
        if !deps.is_empty() {
            let names: Vec<String> = deps
                .iter()
                .map(|id| {
                    let subject =
                        snapshot.tasks.iter().find(|t| t.id == *id).map_or(String::new(), |t| t.subject.clone());
                    format!("#{id} {subject}")
                })
                .collect();
            item = item.child(text(format!("Blocked by {}", names.join(" · "))).font(t.small).color(p.text3).wrap());
        }
        list = list.child(
            item.role("listitem").label(format!("{} {}", task.subject, task_status_text(task, &deps))).px(8.0).py(6.0),
        );
    }
    list
}

//! "Bot routines" section inside Scheduled tasks (`renderer/components/scheduled-tasks-view.tsx`, PR #1130 / UI-22).

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, col, el, row, text};

use crate::host::{ScheduledBotRoutineItem, ScheduledFilterTab, ScheduledLook, ScheduledViewHost};

/// Filter Bot routines alongside scheduled tasks by active/paused tab and search query.
pub fn filter_scheduled_bot_routines<'a>(
    items: &'a [ScheduledBotRoutineItem],
    query: &str,
    tab: ScheduledFilterTab,
) -> Vec<&'a ScheduledBotRoutineItem> {
    let needle = query.trim().to_lowercase();
    items
        .iter()
        .filter(|item| {
            if tab == ScheduledFilterTab::Active && !item.enabled {
                return false;
            }
            if tab == ScheduledFilterTab::Paused && item.enabled {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            item.name.to_lowercase().contains(&needle)
                || item.bot_name.to_lowercase().contains(&needle)
                || item.label.to_lowercase().contains(&needle)
        })
        .collect()
}

/// Render the "Bot routines" section below the Scheduled tasks list (when at least one matches).
pub fn bot_routines_section<H: ScheduledViewHost>(
    host: &H,
    items: &[&ScheduledBotRoutineItem],
    has_tasks_above: bool,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let st = host.scheduled_view_state();
    let mut card =
        col().key("scheduled-bot-routines-card").mt(12.0).radius(RADII.card).fill(p.well).clip_rounded(RADII.card);

    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            card = card.child(el().role("separator").h(1.0).w_full().fill(p.separator));
        }
        let busy = st.busy_routine_id.as_deref() == Some(item.routine_id.as_str());
        let (status_label, status_color) = if item.last_error.is_some() {
            ("Needs attention", BadgeColor::Red)
        } else if item.enabled {
            ("Active", BadgeColor::Green)
        } else {
            ("Paused", BadgeColor::Gray)
        };

        let mut info = col()
            .grow(1.0)
            .min_w(0.0)
            .child(
                row()
                    .items_center()
                    .gap(8.0)
                    .min_w(0.0)
                    .child(text(item.name.clone()).font(t.strong).color(p.text).truncate().min_w(0.0))
                    .child(badge(item.bot_name.clone(), BadgeColor::Gray, false, p, t))
                    .child(badge(status_label, status_color, false, p, t)),
            )
            .child(text(item.label.clone()).font(t.small).color(p.text2).truncate().mt(2.0));

        if item.pending_fire_count > 0 {
            info = info.child(
                text("Finishing an earlier run").font(t.small).color(p.status(Tone::Warning).ink).truncate().mt(2.0),
            );
        } else if item.overdue_since.is_some() {
            info = info.child(text("Overdue").font(t.small).color(p.status(Tone::Warning).ink).truncate().mt(2.0));
        }
        if let Some(err) = &item.last_error {
            info = info.child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink).truncate().mt(2.0));
        }

        let open_bot_id = item.bot_id.clone();
        let run_bot_id = item.bot_id.clone();
        let run_routine_id = item.routine_id.clone();
        let toggle_bot_id = item.bot_id.clone();
        let toggle_routine_id = item.routine_id.clone();
        let enabled = item.enabled;

        let mut toggle = switch::<H>(
            &format!("sched-bot-routine-toggle-{}", item.routine_id),
            &format!("{} {}", if enabled { "Pause" } else { "Resume" }, item.name),
            enabled,
            move |h| h.scheduled_toggle_bot_routine(toggle_bot_id.clone(), toggle_routine_id.clone(), !enabled),
            p,
        );
        if busy {
            toggle = toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
        }

        let row_el = row()
            .key(format!("sched-bot-routine-{}-{}", item.bot_id, item.routine_id))
            .w_full()
            .items_center()
            .gap(12.0)
            .px(16.0)
            .py(12.0)
            .hover_fill(p.list_hover)
            .child(
                el().key(format!("sched-bot-routine-open-{}", item.routine_id))
                    .role("button")
                    .label(format!("Open {} for {}", item.bot_name, item.name))
                    .focusable(true)
                    .grow(1.0)
                    .min_w(0.0)
                    .radius(RADII.control)
                    .focus_fill(p.list_selection)
                    .child(info)
                    .on_press(move |h: &mut H| h.scheduled_open_bot(open_bot_id.clone())),
            )
            .child(
                Button::<H>::new(format!("sched-bot-routine-run-{}", item.routine_id), "Run now")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .icon(&aiden_icons::lucide::PLAY)
                    .disabled(busy)
                    .on_press(move |h, _| h.scheduled_run_bot_routine(run_bot_id.clone(), run_routine_id.clone()))
                    .build(p, t),
            )
            .child(toggle);

        card = card.child(row_el);
    }

    let mut section = col().key("scheduled-bot-routines").role("region").label("Bot routines");
    if has_tasks_above {
        section = section.mt(28.0);
    }
    section.child(text("Bot routines").role("heading").level(2).font(t.strong).color(p.text)).child(card)
}

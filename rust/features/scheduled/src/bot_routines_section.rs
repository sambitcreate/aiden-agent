//! The "Bot routines" list under the scheduled tasks (`renderer/components/scheduled-tasks-view.tsx`).

use aiden_theme::generated::RADII;
use aiden_ui::ShapeExt as _;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::text::{BadgeColor, badge};
use rune::{El, col, el, row, text};

use crate::host::{ScheduledBotRoutineItem, ScheduledFilterTab, ScheduledLook, ScheduledViewHost};

/// The routines the tab and the search show: by name, Bot or schedule.
pub fn filter_scheduled_bot_routines<'a>(
    items: &'a [ScheduledBotRoutineItem],
    query: &str,
    tab: ScheduledFilterTab,
) -> Vec<&'a ScheduledBotRoutineItem> {
    let needle = query.trim().to_lowercase();
    items
        .iter()
        .filter(|item| match tab {
            ScheduledFilterTab::All => true,
            ScheduledFilterTab::Active => item.enabled,
            ScheduledFilterTab::Paused => !item.enabled,
        })
        .filter(|item| {
            needle.is_empty()
                || [&item.name, &item.bot_name, &item.label].iter().any(|text| text.to_lowercase().contains(&needle))
        })
        .collect()
}

/// The section: each routine opens its Bot's chat, runs now, and pauses or resumes.
pub fn bot_routines_section<H: ScheduledViewHost>(
    busy_id: Option<&str>,
    items: &[&ScheduledBotRoutineItem],
    below_tasks: bool,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut card =
        col().key("scheduled-bot-routines-card").mt(12.0).radius(RADII.card).fill(p.well).clip_rounded(RADII.card);
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            card = card.child(el().role("separator").h(1.0).w_full().fill(p.separator));
        }
        let key = format!("{}-{}", item.bot_id, item.routine_id);
        let busy = busy_id == Some(item.routine_id.as_str());
        let enabled = item.enabled;
        let open_bot = item.bot_id.clone();
        let (run, change) = ((*item).clone(), (*item).clone());
        let mut toggle = switch::<H>(
            &format!("sched-routine-toggle-{key}"),
            &format!("{} {} for {}", if enabled { "Pause" } else { "Resume" }, item.name, item.bot_name),
            enabled,
            move |h| h.scheduled_toggle_bot_routine(&change, !enabled),
            p,
        );
        if busy {
            toggle = toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
        }
        card = card.child(
            row()
                .key(format!("sched-routine-{key}"))
                .w_full()
                .items_center()
                .gap(12.0)
                .px(16.0)
                .py(12.0)
                .hover_fill(p.list_hover)
                .child(
                    row()
                        .key(format!("sched-routine-open-{key}"))
                        .role("button")
                        .label(format!("{} {} {}", item.name, item.bot_name, item.label))
                        .focusable(true)
                        .grow(1.0)
                        .min_w(0.0)
                        .items_center()
                        .gap(8.0)
                        .button_shape()
                        .focus_fill(p.list_selection)
                        .child(text(item.name.clone()).font(t.strong).color(p.text).truncate().min_w(0.0))
                        .child(badge(item.bot_name.clone(), BadgeColor::Gray, false, p, t))
                        .child(badge(item.label.clone(), BadgeColor::Gray, false, p, t))
                        .on_press(move |h: &mut H| h.scheduled_open_bot(&open_bot)),
                )
                .child(
                    Button::<H>::new(format!("sched-routine-run-{key}"), "Run now")
                        .aria_label(format!("Run {} for {} now", item.name, item.bot_name))
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .icon(&aiden_icons::lucide::PLAY)
                        .icon_size(14.0)
                        .disabled(busy)
                        .on_press(move |h, _| h.scheduled_run_bot_routine(&run))
                        .build(p, t),
                )
                .child(toggle),
        );
    }
    let section = col()
        .key("scheduled-bot-routines")
        .role("region")
        .label("Bot routines")
        .child(text("Bot routines").role("heading").level(2).font(t.strong).color(p.text))
        .child(card);
    if below_tasks { section.mt(32.0) } else { section }
}

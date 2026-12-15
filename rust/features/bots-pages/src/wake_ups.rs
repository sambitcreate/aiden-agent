//! Bot wake-ups: in-chat wake-up receipt line, Routines tab wake-up rows, and
//! Advanced tab daily check-ins switch (`renderer/main/bots/bot-wake-ups.test.tsx`).

use std::collections::HashSet;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::{Chrome, FieldLayout, field};
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};
use serde::{Deserialize, Serialize};

/// One routine or wake-up entry (`BotRoutine` subset for wake-ups).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotWakeUpRoutine {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub label: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<i64>,
    #[serde(default)]
    pub pending_fire_count: usize,
    #[serde(default)]
    pub is_wake_up: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_at: Option<i64>,
}

impl BotWakeUpRoutine {
    /// A wake-up can be cancelled unless it is mid-fire (`pending_fire_count > 0`).
    pub fn can_cancel(&self) -> bool {
        self.is_wake_up && self.pending_fire_count == 0
    }
}

/// Formats a wake-up time relative to `now_ms` (`botWakeUpWhen`).
pub fn bot_wake_up_when(fire_at_ms: i64, now_ms: i64) -> String {
    let fire_day = fire_at_ms.div_euclid(86_400_000);
    let now_day = now_ms.div_euclid(86_400_000);
    let secs_of_day = fire_at_ms.div_euclid(1_000).rem_euclid(86_400) as u32;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let h12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    let clock = format!("{h12}:{minute:02} {suffix}");
    if fire_day <= now_day {
        format!("at {clock}")
    } else if fire_day == now_day + 1 {
        format!("tomorrow at {clock}")
    } else {
        format!("at {clock}")
    }
}

/// Renders an in-chat wake-up line with Cancel when still active (`bot-wake-ups.test.tsx:85-128`).
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_chat_wake_up_row<S: 'static>(
    wake_up_id: &str,
    fire_at_ms: i64,
    now_ms: i64,
    still_waiting: bool,
    cancelled: bool,
    on_cancel: crate::ActionCallback<S, String>,
    p: &Pal,
    t: &Type,
) -> El {
    let when = bot_wake_up_when(fire_at_ms, now_ms);
    let line = if cancelled { format!("Wake-up {when} (cancelled)") } else { format!("Wake-up {when}") };
    let mut r = row()
        .key(format!("chat-wakeup-{wake_up_id}"))
        .items_center()
        .gap(8.0)
        .child(text(line).font(t.small).color(p.text2));
    if still_waiting && !cancelled {
        let id = wake_up_id.to_owned();
        r = r.child(
            Button::new(format!("chat-wakeup-cancel-{wake_up_id}"), "Cancel")
                .aria_label(format!("Cancel wake-up {when}"))
                .size(Size::Small)
                .variant(Variant::Transparent)
                .on_press(move |s: &mut S, _tx| on_cancel(s, id.clone()))
                .build(p, t),
        );
    }
    r
}

/// Renders the Routines list showing both ordinary routines (clickable to edit) and
/// wake-ups (with note, when, and Cancel that never opens the editor).
pub fn bot_routines_with_wake_ups_list<S: 'static>(
    routines: &[BotWakeUpRoutine],
    now_ms: i64,
    cancelled_ids: &HashSet<String>,
    on_edit_routine: crate::ActionCallback<S, String>,
    on_cancel_wake_up: crate::ActionCallback<S, String>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut list = col().key("bot-routines-list").role("list").label("Routines").gap(6.0);
    for routine in routines {
        if cancelled_ids.contains(&routine.id) {
            continue;
        }
        if routine.is_wake_up {
            let when = routine
                .next_run_at
                .or(routine.fire_at)
                .map(|ts| bot_wake_up_when(ts, now_ms))
                .unwrap_or_else(|| routine.label.clone());
            let mut item =
                row().key(format!("wakeup-row-{}", routine.id)).role("listitem").items_center().gap(8.0).child(
                    col()
                        .child(text(routine.prompt.clone()).font(t.regular).color(p.text))
                        .child(text(when).font(t.small).color(p.text2)),
                );
            if routine.can_cancel() {
                let id = routine.id.clone();
                let cb = on_cancel_wake_up.clone();
                item = item.child(
                    Button::new(format!("wakeup-cancel-{}", routine.id), "Cancel")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb(s, id.clone()))
                        .build(p, t),
                );
            }
            list = list.child(item);
        } else {
            let id = routine.id.clone();
            let cb = on_edit_routine.clone();
            list = list.child(
                row().key(format!("routine-row-{}", routine.id)).role("listitem").child(
                    Button::new(format!("routine-open-{}", routine.id), &routine.name)
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb(s, id.clone()))
                        .build(p, t),
                ),
            );
        }
    }
    list
}

/// Renders the Advanced tab's "Daily check-ins on unfinished work" switch (saves immediately).
pub fn bot_self_wake_ups_switch<S: 'static>(
    enabled: bool,
    on_toggle: crate::ActionCallback<S, bool>,
    p: &Pal,
    t: &Type,
) -> El {
    field(
        "bot-self-wakeups-row",
        "Daily check-ins on unfinished work",
        None,
        switch(
            "bot-self-wakeups-switch",
            "Daily check-ins on unfinished work",
            enabled,
            move |s: &mut S| {
                on_toggle(s, !enabled);
            },
            p,
        ),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )
}

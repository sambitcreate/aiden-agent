//! Bot wake-ups: in-chat wake-up receipt line, Routines tab wake-up rows, and
//! Advanced tab daily check-ins switch (`renderer/main/bots/bot-wake-ups.test.tsx`).

use std::collections::HashSet;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::{Chrome, FieldLayout, field};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};
use serde::{Deserialize, Serialize};

/// A wake-up the Bot set for itself (`BotRoutine` with `wakeUp`). The person can only cancel it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotWakeUpRoutine {
    pub id: String,
    /// The Bot that set it.
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<i64>,
    #[serde(default)]
    pub pending_fire_count: usize,
    /// How its last fire ended, as for a routine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// The revision a cancel names, so one that changed since is refused.
    pub updated_at: i64,
    /// Its place among the Bot's routines and wake-ups, oldest first.
    #[serde(default)]
    pub order: usize,
}

impl BotWakeUpRoutine {
    /// `routineHasError`: its last fire failed, so "Fix with Aiden" is offered.
    pub fn has_error(&self) -> bool {
        crate::routines::has_error(self.last_error.as_deref(), self.last_result.as_deref())
    }

    /// `canCancelWakeUp`: one turned off before it fired can still be cancelled; one mid-fire can't.
    pub fn can_cancel(&self) -> bool {
        self.enabled || self.pending_fire_count == 0
    }
}

/// When a wake-up fires, in this Mac's time zone (`botWakeUpWhen`).
pub fn bot_wake_up_when(fire_at_ms: i64, now_ms: i64) -> String {
    aiden_bots::wake_ups::bot_wake_up_when(fire_at_ms, now_ms, &aiden_schedule::tz::system_timezone())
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

/// The wake-ups under the Bot's routines (`BotWakeUpRow`): name, when and note, with Cancel, and
/// "Fix with Aiden" on one that failed. One being cancelled is gone at once. `fixing` holds the ones
/// whose fix request is being sent.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_wake_ups_list<S: 'static>(
    wake_ups: &[BotWakeUpRoutine],
    now_ms: i64,
    cancelling: &HashSet<String>,
    fixing: &HashSet<String>,
    on_cancel: crate::ActionCallback<S, String>,
    on_fix: crate::ActionCallback<S, String>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let mut shown = wake_ups.iter().filter(|wake_up| !cancelling.contains(&wake_up.id)).peekable();
    shown.peek()?;
    let mut list = col().key("bot-wake-ups-list").role("list").label("Wake-ups").gap(6.0);
    for wake_up in shown {
        let title = wake_up
            .next_run_at
            .map_or_else(|| wake_up.name.clone(), |at| format!("{} {}", wake_up.name, bot_wake_up_when(at, now_ms)));
        let mut words = col()
            .grow(1.0)
            .min_w(0.0)
            .child(text(title).font(t.regular).color(p.text).truncate().min_w(0.0))
            .child(text(wake_up.prompt.clone()).font(t.small).color(p.text2).truncate().min_w(0.0));
        if let Some(error) = wake_up.last_error.as_ref().filter(|error| !error.is_empty()) {
            words = words.child(text(error.clone()).font(t.small).color(p.status(Tone::Red).ink).truncate().min_w(0.0));
        }
        let fix = wake_up.has_error().then(|| {
            let busy = fixing.contains(&wake_up.id);
            crate::routines::fix_button(&wake_up.id, &wake_up.name, busy, on_fix.clone(), p, t)
        });
        let cancel = wake_up.can_cancel().then(|| {
            let (id, on_cancel) = (wake_up.id.clone(), on_cancel.clone());
            Button::new(format!("wakeup-cancel-{}", wake_up.id), "Cancel")
                .size(Size::Small)
                .on_press(move |s: &mut S, tx| {
                    // The row goes with the press, so focus moves to the list's own button.
                    tx.focus("bot-routines-add", true);
                    on_cancel(s, id.clone());
                })
                .build(p, t)
        });
        let row = row().key(format!("wakeup-row-{}", wake_up.id)).role("listitem").items_center().gap(8.0);
        list = list.child(row.child(words).children(fix).children(cancel));
    }
    Some(list)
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

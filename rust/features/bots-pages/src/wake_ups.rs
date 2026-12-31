//! Bot wake-ups: in-chat wake-up receipt line and the Settings page's
//! daily check-ins switch (`renderer/main/bots/bot-wake-ups.test.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::{Chrome, FieldLayout, field};
use aiden_ui::{Pal, Type};
use rune::{El, row, text};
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

/// Renders the Advanced tab's "Daily check-ins on unfinished work" switch (saves immediately).
pub fn bot_self_wake_ups_switch<S: 'static>(
    bot_name: &str,
    enabled: bool,
    on_toggle: crate::ActionCallback<S, bool>,
    p: &Pal,
    t: &Type,
) -> El {
    let about = format!(
        "{bot_name} can set one-time check-ins in this chat, up to a day ahead. Off cancels any still waiting."
    );
    field(
        "bot-self-wakeups-row",
        "Daily check-ins on unfinished work",
        Some(&about),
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

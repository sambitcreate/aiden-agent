//! Bot Advanced → Notifications → Quiet hours (`renderer/main/bots/bot-interruptions-page.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, col, edit_access, el, row, text, text_input};
use serde::{Deserialize, Serialize};

/// Maximum daily proactive notifications limit (`BOT_INTERRUPTIONS_MAX_DAILY_LIMIT`).
pub const BOT_INTERRUPTIONS_MAX_DAILY_LIMIT: u32 = 20;

/// Quiet-hours window (`BotInterruptions["quietHours"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotQuietHours {
    pub enabled: bool,
    pub start: String,
    pub end: String,
}

/// Notification interruption settings for a Bot (`BotInterruptions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotInterruptions {
    pub quiet_hours: BotQuietHours,
    pub daily_limit: u32,
}

impl Default for BotInterruptions {
    fn default() -> Self {
        Self {
            quiet_hours: BotQuietHours { enabled: true, start: "22:00".to_owned(), end: "07:00".to_owned() },
            daily_limit: 5,
        }
    }
}

/// Editable time fields backing the two `Input type="time"` controls.
///
/// Kept apart from [`BotInterruptions`] because the edit buffer (caret, selection) belongs to the
/// view state, while the settings value is what the host saves.
#[derive(Debug, Clone)]
pub struct BotInterruptionsEdits {
    pub start: TextEdit,
    pub end: TextEdit,
}

impl BotInterruptionsEdits {
    pub fn from_value(value: &BotInterruptions) -> Self {
        Self {
            start: TextEdit::new(value.quiet_hours.start.clone()),
            end: TextEdit::new(value.quiet_hours.end.clone()),
        }
    }
}

impl Default for BotInterruptionsEdits {
    fn default() -> Self {
        Self::from_value(&BotInterruptions::default())
    }
}

/// "10:00 PM" for "22:00" (`clockLabel`).
pub fn clock_label(time: &str) -> String {
    let mut parts = time.split(':');
    let hour: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minute: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let h12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{h12}:{minute:02} {suffix}")
}

/// Whether `value` is a valid HTML time input value (`HH:MM`, 24-hour).
fn is_time_value(value: &str) -> bool {
    let mut parts = value.split(':');
    let (Some(h), Some(m), None) = (parts.next(), parts.next(), parts.next()) else { return false };
    if h.len() != 2 || m.len() != 2 || !h.bytes().all(|b| b.is_ascii_digit()) || !m.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let hour: u32 = h.parse().unwrap_or(99);
    let minute: u32 = m.parse().unwrap_or(99);
    hour < 24 && minute < 60
}

/// Pure update helpers used by both the UI controls and host persistence.
impl BotInterruptions {
    pub fn with_quiet_enabled(&self, enabled: bool) -> Self {
        let mut next = self.clone();
        next.quiet_hours.enabled = enabled;
        next
    }

    pub fn with_quiet_start(&self, start: impl Into<String>) -> Self {
        let mut next = self.clone();
        let s = start.into();
        if !s.is_empty() {
            next.quiet_hours.start = s;
        }
        next
    }

    pub fn with_quiet_end(&self, end: impl Into<String>) -> Self {
        let mut next = self.clone();
        let s = end.into();
        if !s.is_empty() {
            next.quiet_hours.end = s;
        }
        next
    }

    pub fn with_daily_limit(&self, limit: i32) -> Self {
        let mut next = self.clone();
        next.daily_limit = limit.clamp(0, BOT_INTERRUPTIONS_MAX_DAILY_LIMIT as i32) as u32;
        next
    }
}

#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn quiet_time_input<S: 'static>(
    key: &'static str,
    label: &'static str,
    edit: &TextEdit,
    edits_access: fn(&mut S) -> &mut BotInterruptionsEdits,
    is_start: bool,
    value: BotInterruptions,
    cb: crate::ActionCallback<S, BotInterruptions>,
    p: &Pal,
    t: &Type,
) -> El {
    text_input(edit, t.regular)
        .key(key)
        .role("textbox")
        .label(label.to_owned())
        .single_line()
        .placeholder("HH:MM".to_owned(), p.text3)
        .color(p.text)
        .on_edit(edit_access(
            move |s: &mut S| if is_start { &mut edits_access(s).start } else { &mut edits_access(s).end },
        ))
        .on_input_change(move |s: &mut S, _tx| {
            let text = if is_start { edits_access(s).start.text.clone() } else { edits_access(s).end.text.clone() };
            if is_time_value(&text) {
                let next = if is_start { value.with_quiet_start(text) } else { value.with_quiet_end(text) };
                cb(s, next);
            }
        })
}

/// Renders `BotInterruptionsFields` (`bot-interruptions-page.tsx`).
///
/// `edits_access` returns the edit buffers that back the two time fields (`Quiet from`,
/// `Quiet until`); `on_change` receives the complete next settings value on every change.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn bot_interruptions_fields<S: 'static>(
    value: &BotInterruptions,
    edits: &BotInterruptionsEdits,
    edits_access: fn(&mut S) -> &mut BotInterruptionsEdits,
    on_change: crate::ActionCallback<S, BotInterruptions>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut quiet_rows: Vec<El> = Vec::new();
    let v_toggle = value.clone();
    let cb_toggle = on_change.clone();
    quiet_rows.push(field(
        "bot-quiet-hours-row",
        "Quiet hours",
        Some("Messages wait until quiet hours end, then arrive together."),
        switch(
            "bot-quiet-hours-switch",
            "Quiet hours",
            value.quiet_hours.enabled,
            move |s: &mut S| cb_toggle(s, v_toggle.with_quiet_enabled(!v_toggle.quiet_hours.enabled)),
            p,
        ),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));

    if value.quiet_hours.enabled {
        let cb_start = on_change.clone();
        let field_start = quiet_time_input(
            "bot-quiet-from",
            "Quiet from",
            &edits.start,
            edits_access,
            true,
            value.clone(),
            cb_start,
            p,
            t,
        );
        quiet_rows.push(field(
            "bot-quiet-from-row",
            "From",
            None,
            field_start,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
        let cb_end = on_change.clone();
        let field_end = quiet_time_input(
            "bot-quiet-until",
            "Quiet until",
            &edits.end,
            edits_access,
            false,
            value.clone(),
            cb_end,
            p,
            t,
        );
        quiet_rows.push(field(
            "bot-quiet-until-row",
            "Until",
            None,
            field_end,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }

    let v_dec = value.clone();
    let cb_dec = on_change.clone();
    let dec_btn = Button::new("bot-notif-fewer", "Fewer notifications")
        .icon(&aiden_icons::lucide::MINUS)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Filled)
        .disabled(value.daily_limit == 0)
        .on_press(move |s: &mut S, _tx| {
            cb_dec(s, v_dec.with_daily_limit(v_dec.daily_limit as i32 - 1));
        })
        .build(p, t);

    let v_inc = value.clone();
    let cb_inc = on_change;
    let inc_btn = Button::new("bot-notif-more", "More notifications")
        .icon(&aiden_icons::lucide::PLUS)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Filled)
        .disabled(value.daily_limit >= BOT_INTERRUPTIONS_MAX_DAILY_LIMIT)
        .on_press(move |s: &mut S, _tx| {
            cb_inc(s, v_inc.with_daily_limit(v_inc.daily_limit as i32 + 1));
        })
        .build(p, t);

    let limit_output = el()
        .key("bot-notif-limit")
        .role("status")
        .label("Notifications a day")
        .child(text(value.daily_limit.to_string()).font(t.strong).color(p.text));

    let stepper = row().items_center().gap(8.0).child(dec_btn).child(limit_output).child(inc_btn);

    let daily_rows = vec![field(
        "bot-notif-daily-row",
        "Notifications a day",
        Some(
            "Routine results and suggestions past this stay in the chat. Alerts that need you still arrive after quiet hours.",
        ),
        stepper,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];

    col()
        .gap(16.0)
        .child(field_set("bot-quiet-hours-set", "Quiet hours", None, quiet_rows, Chrome::Settings, p, t))
        .child(field_set("bot-each-day-set", "Each day", None, daily_rows, Chrome::Settings, p, t))
}

/// `BOT_DISMISSED_UNKNOWN_COST_HINT`: shown in chat when an unknown-cost issue's interrupted turn was dismissed.
pub const BOT_DISMISSED_UNKNOWN_COST_HINT: &str = "The interrupted run was dismissed before its provider charge could be confirmed. Send a new message when you’re ready to review and confirm it.";

/// Partition an in-chat `BotIssue`'s actions per `#1127`:
/// hides `open_chat`, offers `Resume` for interrupted `execution:`/`execution-cost:` issues,
/// and shows the dismissed-cost hint when `execution-cost:` is no longer interrupted.
pub(crate) fn in_chat_issue_layout(
    issue: &serde_json::Value,
    interrupted: bool,
) -> (Vec<&serde_json::Value>, bool, bool) {
    let offered = issue.get("actions").and_then(serde_json::Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let has_open_chat = offered.iter().any(|a| a.get("kind").and_then(serde_json::Value::as_str) == Some("open_chat"));
    let visible: Vec<&serde_json::Value> =
        offered.iter().filter(|a| a.get("kind").and_then(serde_json::Value::as_str) != Some("open_chat")).collect();
    let dedupe = issue.get("dedupeKey").and_then(serde_json::Value::as_str).unwrap_or_default();
    let is_cost = dedupe.starts_with("execution-cost:");
    let is_exec = is_cost || dedupe.starts_with("execution:");
    (visible, has_open_chat && is_exec && interrupted, has_open_chat && is_cost && !interrupted)
}

/// Render an in-chat `BotIssueCard` inside `BotChatPane` (`#1127` / UI-23).
pub(crate) fn render_in_chat_issue_card<S: 'static>(
    state: &crate::chat_pane::BotChatPaneState,
    issue_id: &str,
    issue: &serde_json::Value,
    cb: &crate::ActionCallback<S, crate::chat_pane::BotChatPaneAction>,
    p: &Pal,
    t: &Type,
) -> El {
    use crate::chat_pane::{BotCard, BotChatPaneAction, bot_issue_action_label};
    use aiden_ui::components::button::{Size, Variant};

    let title = issue.get("title").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let interrupted = state.session_state().is_interrupted();
    let (visible, show_resume, show_hint) = in_chat_issue_layout(issue, interrupted);
    let mut children = vec![text(title.clone()).font(t.strong).color(p.text).wrap()];
    if let Some(body) = issue.get("body").and_then(serde_json::Value::as_str).filter(|b| !b.is_empty()) {
        children.push(text(body.to_owned()).font(t.small).color(p.text2).wrap());
    }
    if show_hint {
        children.push(text(BOT_DISMISSED_UNKNOWN_COST_HINT).font(t.small).color(p.text3).wrap());
    }
    let busy = state.card_busy(&BotCard::Issue { issue_id: issue_id.to_owned() }).is_some();
    if !visible.is_empty() || show_resume {
        let mut actions = row().gap(8.0);
        for (index, action) in visible.iter().enumerate() {
            let variant =
                if !show_resume && index + 1 == visible.len() { Variant::Accent } else { Variant::Transparent };
            actions = actions.child(crate::chat_pane_view::button(
                format!("bcp-issue-act-{issue_id}-{index}"),
                bot_issue_action_label(action),
                variant,
                Size::Small,
                busy,
                cb.clone(),
                BotChatPaneAction::AnswerIssue { issue_id: issue_id.to_owned(), action: (*action).clone() },
                p,
                t,
            ));
        }
        if show_resume {
            let label = if state.resume_sending { "Working…" } else { "Resume" };
            actions = actions.child(crate::chat_pane_view::button(
                format!("bcp-issue-resume-{issue_id}"),
                label,
                Variant::Accent,
                Size::Small,
                busy || state.resume_sending,
                cb.clone(),
                BotChatPaneAction::Resume,
                p,
                t,
            ));
        }
        children.push(actions);
    }
    crate::chat_pane_view::card_group("bcp-issue-card", title, children, p, t)
}

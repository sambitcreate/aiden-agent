//! Profile → What I've learned (`renderer/main/bots/bot-learning-page.tsx`) and
//! `LessonProposalCard` (`renderer/components/bots/lesson-cards.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};
use serde::{Deserialize, Serialize};

use crate::panel_fields::{failure, group, loading_row, stacked, words};

/// Conflict toast shown when a learning change can no longer be undone here.
pub const BOT_LEARNING_CONFLICT_MESSAGE: &str = "This changed since. Edit it on the Memory page.";

/// One learned lesson (`BotLearningOverview["lessons"][i]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLearnedLesson {
    pub id: String,
    pub bot_id: String,
    pub lesson: String,
    pub source: String,
    pub status: String,
    pub created_at: i64,
}

/// One follow-up noted by the Bot (`BotLearningOverview["followUps"][i]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLearningFollowUp {
    pub id: String,
    pub text: String,
    pub due_date: String,
    pub status: String,
}

/// One recent learning change (`BotLearningOverview["changes"][i]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLearningChange {
    pub id: String,
    pub bot_id: String,
    pub at: i64,
    pub kind: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_of: Option<String>,
}

/// Overview returned by `bots:learning:get` (`BotLearningOverview`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLearningOverview {
    pub lessons: Vec<BotLearnedLesson>,
    pub follow_ups: Vec<BotLearningFollowUp>,
    pub changes: Vec<BotLearningChange>,
}

/// Lesson proposal card payload (`BotLessonCardData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLessonCardData {
    pub lesson_id: String,
    pub lesson: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<usize>,
}

/// Decision for a lesson proposal (`"keep" | "dismiss"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LessonDecision {
    Keep,
    Dismiss,
}

/// Status of a lesson proposal card (`"pending" | "active" | "dismissed" | "retired"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LessonCardStatus {
    Pending,
    Active,
    Dismissed,
    Retired,
}

/// "12/30/2026, 3:30:05 PM", on this computer's clock (`toLocaleString`).
fn changed_when(at_ms: i64) -> String {
    let zone = aiden_schedule::tz::system_timezone();
    let Some(at) = aiden_schedule::tz::to_local_datetime(&zone, at_ms.div_euclid(1_000)) else {
        return String::new();
    };
    let day = at.date();
    let (half, hour) = (if at.hour() < 12 { "AM" } else { "PM" }, at.hour() % 12);
    let hour = if hour == 0 { 12 } else { hour };
    format!(
        "{}/{}/{}, {hour}:{:02}:{:02} {half}",
        u8::from(day.month()),
        day.day(),
        day.year(),
        at.minute(),
        at.second()
    )
}

/// Renders `BotLearningSections` (`bot-learning-page.tsx`); `overview` is absent while it is read.
pub fn bot_learning_sections<S: 'static>(
    bot_name: &str,
    overview: Option<&BotLearningOverview>,
    on_remove_lesson: crate::ActionCallback<S, String>,
    on_undo_change: crate::ActionCallback<S, String>,
    p: &Pal,
    t: &Type,
) -> El {
    let page = col().key("bot-learning-page").w_full().min_w(0.0);
    let Some(overview) = overview else {
        let rows = vec![loading_row("bot-learning-reading", "Loading what this Bot learned", p)];
        return page.child(group("bot-learning-loading", "What I've learned", None, rows, p, t));
    };
    if overview.lessons.is_empty() && overview.follow_ups.is_empty() && overview.changes.is_empty() {
        let line = format!("{bot_name} will show what it learns here.");
        let row = words("bot-learning-empty", "Nothing yet", Some(&line), p, t);
        return page.child(group("bot-learning-empty-set", "What I've learned", None, vec![row], p, t));
    }
    let button = |key: String, label: &str, name: String, id: &str, act: &crate::ActionCallback<S, String>| {
        let (act, id) = (act.clone(), id.to_owned());
        Button::new(key, label)
            .aria_label(name)
            .size(Size::Small)
            .variant(Variant::Transparent)
            .on_press(move |s: &mut S, _tx| act(s, id.clone()))
            .build(p, t)
    };
    let lessons = overview.lessons.iter().map(|lesson| {
        let from = if lesson.source == "correction" { "From your correction" } else { "From its routine runs" };
        let name = format!("Remove lesson: {}", lesson.lesson);
        let remove = button(format!("bot-lesson-remove-{}", lesson.id), "Remove", name, &lesson.id, &on_remove_lesson);
        stacked(&format!("bot-lesson-{}", lesson.id), &lesson.lesson, Some(from), remove, p, t)
    });
    let follow_ups = overview.follow_ups.iter().map(|follow_up| {
        let due = format!("Due {}", follow_up.due_date);
        words(&format!("bot-followup-{}", follow_up.id), &follow_up.text, Some(&due), p, t)
    });
    let changes = overview.changes.iter().map(|change| {
        let control = if change.undone_at.is_some() || change.undo_of.is_some() {
            let word = if change.undo_of.is_some() { "Undo" } else { "Undone" };
            text(word).font(t.small).color(p.text3)
        } else {
            let name = format!("Undo: {}", change.summary);
            button(format!("bot-change-undo-{}", change.id), "Undo", name, &change.id, &on_undo_change)
        };
        let when = changed_when(change.at);
        stacked(&format!("bot-change-{}", change.id), &change.summary, Some(&when), control, p, t)
    });
    let sets = [
        ("bot-learning-lessons", "Lessons", lessons.collect::<Vec<_>>()),
        ("bot-learning-followups", "Follow-ups", follow_ups.collect()),
        ("bot-learning-changes", "Recent changes", changes.collect()),
    ];
    page.children(
        sets.into_iter()
            .filter(|(_, _, rows)| !rows.is_empty())
            .map(|(key, title, rows)| group(key, title, None, rows, p, t)),
    )
}

/// Renders `LessonProposalCard` (`renderer/components/bots/lesson-cards.tsx`).
pub fn lesson_proposal_card<S: 'static>(
    lesson: &BotLessonCardData,
    status: LessonCardStatus,
    busy: bool,
    on_respond: crate::ActionCallback<S, LessonDecision>,
    p: &Pal,
    t: &Type,
) -> El {
    if status != LessonCardStatus::Pending {
        let receipt = if status == LessonCardStatus::Active {
            format!("Added lesson: {}", lesson.lesson)
        } else {
            format!("Not added: {}", lesson.lesson)
        };
        let color = if status == LessonCardStatus::Active { p.status(Tone::Green).ink } else { p.text2 };
        return row()
            .key(format!("lesson-receipt-{}", lesson.lesson_id))
            .items_center()
            .gap(6.0)
            .child(text(receipt).font(t.small).color(color));
    }

    let title = match &lesson.routine_name {
        Some(name) if !name.is_empty() => format!("I learned something about {name}"),
        _ => "I learned something".to_owned(),
    };

    let mut body = col()
        .gap(4.0)
        .child(text(title).font(t.strong).color(p.text))
        .child(text(lesson.lesson.clone()).font(t.regular).color(p.text));
    if let Some(runs) = lesson.runs
        && runs > 0
    {
        let suffix = if runs == 1 { "" } else { "s" };
        body = body.child(text(format!("Based on {runs} recent run{suffix}")).font(t.small).color(p.text2));
    }

    let cb_dismiss = on_respond.clone();
    let not_now_btn = Button::new(format!("lesson-dismiss-{}", lesson.lesson_id), "Not now")
        .size(Size::Small)
        .variant(Variant::Transparent)
        .disabled(busy)
        .on_press(move |s: &mut S, _tx| cb_dismiss(s, LessonDecision::Dismiss))
        .build(p, t);

    let add_btn = Button::new(format!("lesson-add-{}", lesson.lesson_id), "Add")
        .size(Size::Small)
        .variant(Variant::Filled)
        .disabled(busy)
        .on_press(move |s: &mut S, _tx| on_respond(s, LessonDecision::Keep))
        .build(p, t);

    col()
        .key(format!("lesson-card-{}", lesson.lesson_id))
        .label(format!("Lesson: {}", lesson.lesson))
        .gap(8.0)
        .child(body)
        .child(row().gap(8.0).justify_end().child(not_now_btn).child(add_btn))
}

/// The page while what the Bot learned can't be read.
pub fn bot_learning_failed<S: 'static>(on_again: impl Fn(&mut S) + 'static, p: &Pal, t: &Type) -> El {
    let again = Button::new("bot-learning-again", "Try again")
        .size(Size::Small)
        .variant(Variant::Filled)
        .on_press(move |s: &mut S, _tx| on_again(s))
        .build(p, t);
    failure("bot-learning-failed", "Aiden couldn’t read what this Bot learned.", again, p, t)
}

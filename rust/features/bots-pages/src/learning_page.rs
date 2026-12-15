//! Profile → What I've learned (`renderer/main/bots/bot-learning-page.tsx`) and
//! `LessonProposalCard` (`renderer/components/bots/lesson-cards.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};
use serde::{Deserialize, Serialize};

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

/// Renders `BotLearningSections` (`bot-learning-page.tsx`).
pub fn bot_learning_sections<S: 'static>(
    bot_name: &str,
    overview: Option<&BotLearningOverview>,
    on_remove_lesson: crate::ActionCallback<S, String>,
    on_undo_change: crate::ActionCallback<S, String>,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(overview) = overview else {
        return rune::el();
    };
    if overview.lessons.is_empty() && overview.follow_ups.is_empty() && overview.changes.is_empty() {
        return field_set(
            "bot-learning-empty-set",
            "What I've learned",
            None,
            vec![field(
                "bot-learning-empty",
                "Nothing yet",
                Some(&format!("{bot_name} will show what it learns here.")),
                rune::el(),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            )],
            Chrome::Settings,
            p,
            t,
        );
    }

    let mut container = col().gap(16.0);

    if !overview.lessons.is_empty() {
        let rows = overview
            .lessons
            .iter()
            .map(|lesson| {
                let id = lesson.id.clone();
                let cb = on_remove_lesson.clone();
                let desc = if lesson.source == "correction" { "From your correction" } else { "From its routine runs" };
                let btn = Button::new(format!("bot-lesson-remove-{}", lesson.id), "Remove")
                    .aria_label(format!("Remove lesson: {}", lesson.lesson))
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb(s, id.clone()))
                    .build(p, t);
                field(
                    &format!("bot-lesson-{}", lesson.id),
                    &lesson.lesson,
                    Some(desc),
                    btn,
                    FieldLayout::Trailing,
                    Chrome::Settings,
                    p,
                    t,
                )
            })
            .collect();
        container = container.child(field_set("bot-learning-lessons", "Lessons", None, rows, Chrome::Settings, p, t));
    }

    if !overview.follow_ups.is_empty() {
        let rows = overview
            .follow_ups
            .iter()
            .map(|fu| {
                field(
                    &format!("bot-followup-{}", fu.id),
                    &fu.text,
                    Some(&format!("Due {}", fu.due_date)),
                    rune::el(),
                    FieldLayout::Trailing,
                    Chrome::Settings,
                    p,
                    t,
                )
            })
            .collect();
        container =
            container.child(field_set("bot-learning-followups", "Follow-ups", None, rows, Chrome::Settings, p, t));
    }

    if !overview.changes.is_empty() {
        let rows = overview
            .changes
            .iter()
            .map(|change| {
                let control = if change.undone_at.is_some() || change.undo_of.is_some() {
                    let word = if change.undo_of.is_some() { "Undo" } else { "Undone" };
                    text(word.to_owned()).font(t.small).color(p.text3)
                } else {
                    let id = change.id.clone();
                    let cb = on_undo_change.clone();
                    Button::new(format!("bot-change-undo-{}", change.id), "Undo")
                        .aria_label(format!("Undo: {}", change.summary))
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb(s, id.clone()))
                        .build(p, t)
                };
                field(
                    &format!("bot-change-{}", change.id),
                    &change.summary,
                    None,
                    control,
                    FieldLayout::Trailing,
                    Chrome::Settings,
                    p,
                    t,
                )
            })
            .collect();
        container =
            container.child(field_set("bot-learning-changes", "Recent changes", None, rows, Chrome::Settings, p, t));
    }

    container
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

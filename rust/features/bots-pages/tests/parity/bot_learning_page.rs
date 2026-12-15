//! port-of: renderer/main/bots/bot-learning-page.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::learning_page::{
    BotLearnedLesson, BotLearningChange, BotLearningFollowUp, BotLearningOverview, BotLessonCardData, LessonCardStatus,
    LessonDecision, bot_learning_sections, lesson_proposal_card,
};
use rune::{Cx, El};

use super::{all_text, kit, mount_with};

struct PageState {
    overview: BotLearningOverview,
    calls: Vec<String>,
}

fn page_view(s: &PageState, _: &mut Cx<PageState>) -> El {
    let (p, t, _) = kit();
    bot_learning_sections(
        "Scout",
        Some(&s.overview),
        Rc::new(|st: &mut PageState, lesson_id: String| st.calls.push(format!("remove:{lesson_id}"))),
        Rc::new(|st: &mut PageState, change_id: String| st.calls.push(format!("undo:{change_id}"))),
        &p,
        &t,
    )
}

fn sample_overview() -> BotLearningOverview {
    BotLearningOverview {
        lessons: vec![BotLearnedLesson {
            id: "l1".to_owned(),
            bot_id: "bot-a".to_owned(),
            lesson: "Put the totals first.".to_owned(),
            source: "correction".to_owned(),
            status: "active".to_owned(),
            created_at: 1,
        }],
        follow_ups: vec![BotLearningFollowUp {
            id: "f1".to_owned(),
            text: "Check the invoice".to_owned(),
            due_date: "2026-10-30".to_owned(),
            status: "proposed".to_owned(),
        }],
        changes: vec![BotLearningChange {
            id: "c1".to_owned(),
            bot_id: "bot-a".to_owned(),
            at: 1,
            kind: "memory_tidy".to_owned(),
            summary: "Tidied memory".to_owned(),
            undone_at: None,
            undo_of: None,
        }],
    }
}

/// ts: lists lessons, follow-ups and recent changes; Remove and Undo call the page's API
#[test]
fn lists_lessons_follow_ups_and_recent_changes_remove_and_undo_call_the_pages_api() {
    let mut h = mount_with(PageState { overview: sample_overview(), calls: Vec::new() }, page_view);
    let txt = all_text(&h);
    assert!(txt.contains("Put the totals first."), "got: {txt}");
    assert!(txt.contains("Check the invoice"), "got: {txt}");

    h.click("bot-lesson-remove-l1");
    h.click("bot-change-undo-c1");
    h.settle();
    let mut calls = h.state().calls.clone();
    calls.sort();
    assert_eq!(calls, vec!["remove:l1", "undo:c1"]);
}

/// ts: the empty state shows when nothing was learned
#[test]
fn the_empty_state_shows_when_nothing_was_learned() {
    let h = mount_with(PageState { overview: BotLearningOverview::default(), calls: Vec::new() }, page_view);
    assert!(all_text(&h).contains("Nothing yet"));
}

struct CardState {
    lesson: BotLessonCardData,
    status: LessonCardStatus,
    answers: Vec<LessonDecision>,
}

fn card_view(s: &CardState, _: &mut Cx<CardState>) -> El {
    let (p, t, _) = kit();
    lesson_proposal_card(
        &s.lesson,
        s.status,
        false,
        Rc::new(|st: &mut CardState, decision: LessonDecision| {
            st.answers.push(decision);
            st.status = match decision {
                LessonDecision::Keep => LessonCardStatus::Active,
                LessonDecision::Dismiss => LessonCardStatus::Dismissed,
            };
        }),
        &p,
        &t,
    )
}

/// ts: a lesson card shows the routine and its evidence; Add responds keep and settles to a receipt
#[test]
fn a_lesson_card_shows_the_routine_and_its_evidence_add_responds_keep_and_settles_to_a_receipt() {
    let mut h = mount_with(
        CardState {
            lesson: BotLessonCardData {
                lesson_id: "l2".to_owned(),
                lesson: "Lead with the calendar.".to_owned(),
                routine_name: Some("Briefing".to_owned()),
                runs: Some(3),
            },
            status: LessonCardStatus::Pending,
            answers: Vec::new(),
        },
        card_view,
    );
    let txt = all_text(&h);
    assert!(txt.contains("I learned something about Briefing"), "got: {txt}");
    assert!(txt.contains("Based on 3 recent runs"), "got: {txt}");

    h.click("lesson-add-l2");
    h.settle();
    assert!(all_text(&h).contains("Added lesson: Lead with the calendar."));
    assert_eq!(h.state().answers, vec![LessonDecision::Keep]);
}

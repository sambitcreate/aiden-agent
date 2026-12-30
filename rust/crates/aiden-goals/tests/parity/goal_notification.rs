//! port-of: renderer/lib/goal-notification.test.ts

use aiden_goals::{
    GoalCause, GoalNotification, GoalSource, GoalStatus, GoalView, goal_notification_category,
    settled_goal_notification,
};
use aiden_shared::notification_preview::{NotificationCategory, format_notification};

fn active() -> GoalView {
    GoalView {
        id: "goal-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        objective: "Make the test suite pass".to_owned(),
        status: GoalStatus::Active,
        rounds: 4,
        max_rounds: 50,
        stalls: 0,
        reason: None,
        cause: None,
        source: GoalSource::Slash,
        set_at: 1,
        updated_at: 2,
        revision: 5,
        check: None,
        window_wanted: None,
    }
}

/// rust-only (a main v0.74 title): a goal that settles on its own is announced with its reason
#[test]
fn a_goal_that_settles_on_its_own_is_announced_with_its_reason() {
    let settled = |status, cause, reason: Option<&str>| {
        let goal = GoalView { status, cause, reason: reason.map(str::to_owned), ..active() };
        settled_goal_notification(&goal).expect("a notice")
    };
    assert_eq!(
        settled(GoalStatus::Done, Some(GoalCause::Done), Some("All 214 tests pass")),
        GoalNotification { title: "Goal done".to_owned(), body: "All 214 tests pass".to_owned() }
    );
    assert_eq!(
        settled(GoalStatus::NeedsYou, Some(GoalCause::Blocked), Some("Needs an API key")),
        GoalNotification { title: "Goal needs you".to_owned(), body: "Needs an API key".to_owned() }
    );
    assert_eq!(settled(GoalStatus::Paused, Some(GoalCause::Stalled), Some("Not making progress")).title, "Goal paused");
    assert_eq!(settled(GoalStatus::Paused, Some(GoalCause::ChatClosed), None).title, "Goal paused");
    // A bare status word falls back to the objective.
    assert_eq!(settled(GoalStatus::Done, None, Some("Done")).body, "Make the test suite pass");
}

/// rust-only (a main v0.74 title): an active goal and the person's own pause say nothing
#[test]
fn an_active_goal_and_the_persons_own_pause_say_nothing() {
    assert_eq!(settled_goal_notification(&active()), None);
    assert_eq!(settled_goal_notification(&GoalView { rounds: 5, ..active() }), None);
    let paused = GoalView {
        status: GoalStatus::Paused,
        cause: Some(GoalCause::Person),
        reason: Some("Paused".to_owned()),
        ..active()
    };
    assert_eq!(settled_goal_notification(&paused), None);
}

/// ts: a long reason is cut to one short line
#[test]
fn a_long_reason_is_cut_to_one_short_line() {
    let reason = Some(format!("Blocked:\n{}", "x".repeat(300)));
    let goal = GoalView { status: GoalStatus::NeedsYou, reason, ..active() };
    let notice = settled_goal_notification(&goal).expect("a notice");
    let category = goal_notification_category(goal.status);
    assert_eq!(category, NotificationCategory::NeedsInput);
    // The banner's rule makes the line (`showGoalNotification`, goal-main.ts:346-365 at 949c8031c2).
    let body = format_notification(&notice.title, "Goal update", &notice.body, category, true).body;
    assert_eq!(body.chars().count(), 120);
    assert!(body.ends_with('…'));
    assert!(!body.contains('\n'));
}

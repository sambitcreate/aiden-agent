//! port-of: renderer/lib/goal-notification.test.ts

use aiden_goals::{
    GoalCause, GoalNotification, GoalSource, GoalStatus, GoalView, goal_settle_notification, window_shows_chat,
};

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

/// ts: a goal that settles on its own is announced once, with its reason
#[test]
fn settled_goal_announced_once_with_reason() {
    let a = active();
    let done = GoalView {
        status: GoalStatus::Done,
        cause: Some(GoalCause::Done),
        reason: Some("All 214 tests pass".to_owned()),
        ..a.clone()
    };
    assert_eq!(
        goal_settle_notification(Some(&a), Some(&done)),
        Some(GoalNotification { title: "Goal done".to_owned(), body: "All 214 tests pass".to_owned() })
    );
    let needs = GoalView {
        status: GoalStatus::NeedsYou,
        cause: Some(GoalCause::Blocked),
        reason: Some("Needs an API key".to_owned()),
        ..a.clone()
    };
    assert_eq!(
        goal_settle_notification(Some(&a), Some(&needs)),
        Some(GoalNotification { title: "Goal needs you".to_owned(), body: "Needs an API key".to_owned() })
    );
    let stalled = GoalView {
        status: GoalStatus::Paused,
        cause: Some(GoalCause::Stalled),
        reason: Some("Not making progress".to_owned()),
        ..a.clone()
    };
    assert_eq!(goal_settle_notification(Some(&a), Some(&stalled)).expect("notif").title, "Goal paused");
    let bare_done = GoalView { status: GoalStatus::Done, reason: Some("Done".to_owned()), ..a.clone() };
    assert_eq!(goal_settle_notification(Some(&a), Some(&bare_done)).expect("notif").body, "Make the test suite pass");
    assert_eq!(goal_settle_notification(Some(&bare_done), Some(&bare_done)), None);
}

/// ts: the person's own pause or clear, a new round, an unknown earlier state and a replaced goal say nothing
#[test]
fn person_pause_clear_new_round_unknown_prev_replaced_say_nothing() {
    let a = active();
    let person_paused = GoalView {
        status: GoalStatus::Paused,
        cause: Some(GoalCause::Person),
        reason: Some("Paused".to_owned()),
        ..a.clone()
    };
    assert_eq!(goal_settle_notification(Some(&a), Some(&person_paused)), None);
    assert_eq!(goal_settle_notification(Some(&a), None), None);
    let next_round = GoalView { rounds: 5, ..a.clone() };
    assert_eq!(goal_settle_notification(Some(&a), Some(&next_round)), None);
    let done = GoalView { status: GoalStatus::Done, ..a.clone() };
    assert_eq!(goal_settle_notification(None, Some(&done)), None);
    let replaced = GoalView { id: "goal-2".to_owned(), status: GoalStatus::Done, ..a.clone() };
    assert_eq!(goal_settle_notification(Some(&a), Some(&replaced)), None);
}

/// ts: a long reason is cut to one short line
#[test]
fn long_reason_cut_to_one_short_line() {
    let a = active();
    let long =
        GoalView { status: GoalStatus::NeedsYou, reason: Some(format!("Blocked:\n{}", "x".repeat(300))), ..a.clone() };
    let body = goal_settle_notification(Some(&a), Some(&long)).expect("notif").body;
    assert_eq!(body.chars().count(), 120);
    assert!(body.ends_with('…'));
    assert!(!body.contains('\n'));
}

/// ts: only a focused window on that chat counts as showing it
#[test]
fn only_focused_window_on_chat_counts() {
    assert!(window_shows_chat(true, "/chat/chat-1", "chat-1"));
    assert!(!window_shows_chat(false, "/chat/chat-1", "chat-1"));
    assert!(!window_shows_chat(true, "/chat/chat-2", "chat-1"));
    assert!(!window_shows_chat(true, "/settings", "chat-1"));
}

#[test]
fn settled_goal_notification_handles_settled_views_directly_for_main_process() {
    use aiden_goals::settled_goal_notification;

    let a = active();
    assert_eq!(settled_goal_notification(&a), None);
    let done = GoalView {
        status: GoalStatus::Done,
        cause: Some(GoalCause::Done),
        reason: Some("Shipped".to_owned()),
        ..a.clone()
    };
    assert_eq!(
        settled_goal_notification(&done),
        Some(GoalNotification { title: "Goal done".to_owned(), body: "Shipped".to_owned() })
    );
    let person_paused = GoalView { status: GoalStatus::Paused, cause: Some(GoalCause::Person), ..a };
    assert_eq!(settled_goal_notification(&person_paused), None);
}

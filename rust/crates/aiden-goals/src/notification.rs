//! Desktop settle notification helpers (`renderer/lib/goal-notification.ts`), read by the goal loop's owner.

use aiden_shared::notification_preview::NotificationCategory;

use crate::types::{GoalCause, GoalStatus, GoalView};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalNotification {
    pub title: String,
    pub body: String,
}

/// `categoryForGoalStatus` (`main/services/goal/goal-main.ts`).
pub fn goal_notification_category(status: GoalStatus) -> NotificationCategory {
    match status {
        GoalStatus::NeedsYou => NotificationCategory::NeedsInput,
        GoalStatus::Done => NotificationCategory::GoalDone,
        GoalStatus::Paused | GoalStatus::Active => NotificationCategory::GoalPaused,
    }
}

/// What to say for a goal that has just left active, or `None` for nothing (`#1080`).
/// The detail is whole and as it was written: the banner makes it one short line, after it has hidden
/// credentials. (Main cuts it here, so the start of a key could stay readable.)
pub fn settled_goal_notification(goal: &GoalView) -> Option<GoalNotification> {
    if goal.status == GoalStatus::Active {
        return None;
    }
    if goal.status == GoalStatus::Paused && goal.cause == Some(GoalCause::Person) {
        return None;
    }
    let title = match goal.status {
        GoalStatus::Done => "Goal done",
        GoalStatus::NeedsYou => "Goal needs you",
        GoalStatus::Paused | GoalStatus::Active => "Goal paused",
    };
    let detail = match goal.reason.as_deref() {
        Some(r) if !r.is_empty() && r != "Done" && r != "Needs you" => r,
        _ => goal.objective.as_str(),
    };
    Some(GoalNotification { title: title.to_owned(), body: detail.to_owned() })
}

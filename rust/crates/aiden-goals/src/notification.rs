//! Desktop settle notification helpers (`renderer/lib/goal-notification.ts`), read by the goal loop's owner.

use crate::types::{GoalCause, GoalStatus, GoalView};

const BODY_MAX_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalNotification {
    pub title: String,
    pub body: String,
}

/// What to say for a goal that has just left active, or `None` for nothing (`#1080`).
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
    let raw_detail = match goal.reason.as_deref() {
        Some(r) if !r.is_empty() && r != "Done" && r != "Needs you" => r,
        _ => goal.objective.as_str(),
    };
    let detail = raw_detail.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = detail.chars().collect();
    let body = if chars.len() > BODY_MAX_CHARS {
        let mut s: String = chars[..BODY_MAX_CHARS - 1].iter().collect();
        s.push('…');
        s
    } else {
        detail
    };
    Some(GoalNotification { title: title.to_owned(), body })
}

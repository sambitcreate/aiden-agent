//! Pure goal bar view model (`renderer/lib/goal-bar-view.ts`).

use crate::types::{GoalCause, GoalStatus, GoalView, goal_round_label};

pub const GOAL_WINDOW_WANTED_DETAIL: &str = "Open this chat to let Aiden use the browser or Computer Use";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalBarAction {
    Pause,
    Resume,
    KeepGoing,
    ContinueHere,
    Clear,
}

impl GoalBarAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::KeepGoing => "Keep going",
            Self::ContinueHere => "Continue here",
            Self::Clear => "Clear",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalBarTone {
    Neutral,
    Warning,
    Green,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalBarIcon {
    Working,
    Paused,
    NeedsYou,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalBarView {
    pub title: String,
    pub detail: String,
    pub tone: GoalBarTone,
    pub icon: GoalBarIcon,
    pub actions: Vec<GoalBarAction>,
    pub primary: Option<GoalBarAction>,
}

pub fn goal_bar_view(goal: &GoalView) -> GoalBarView {
    if goal.window_wanted == Some(true)
        && (goal.status == GoalStatus::NeedsYou
            || (goal.status == GoalStatus::Paused && goal.cause != Some(GoalCause::Person)))
    {
        return GoalBarView {
            title: if goal.status == GoalStatus::NeedsYou { "Needs you".to_owned() } else { "Paused".to_owned() },
            detail: GOAL_WINDOW_WANTED_DETAIL.to_owned(),
            tone: GoalBarTone::Warning,
            icon: if goal.status == GoalStatus::NeedsYou { GoalBarIcon::NeedsYou } else { GoalBarIcon::Paused },
            actions: vec![GoalBarAction::ContinueHere, GoalBarAction::Clear],
            primary: Some(GoalBarAction::ContinueHere),
        };
    }
    match goal.status {
        GoalStatus::Active => GoalBarView {
            title: format!("Working · {}", goal_round_label(goal.rounds, goal.max_rounds, goal.check.is_some())),
            detail: goal.objective.clone(),
            tone: GoalBarTone::Neutral,
            icon: GoalBarIcon::Working,
            actions: vec![GoalBarAction::Pause, GoalBarAction::Clear],
            primary: None,
        },
        GoalStatus::Paused => {
            if goal.cause == Some(GoalCause::Person) {
                GoalBarView {
                    title: "Paused".to_owned(),
                    detail: goal.objective.clone(),
                    tone: GoalBarTone::Neutral,
                    icon: GoalBarIcon::Paused,
                    actions: vec![GoalBarAction::Resume, GoalBarAction::Clear],
                    primary: Some(GoalBarAction::Resume),
                }
            } else {
                GoalBarView {
                    title: "Paused".to_owned(),
                    detail: goal.reason.clone().unwrap_or_else(|| goal.objective.clone()),
                    tone: GoalBarTone::Warning,
                    icon: GoalBarIcon::Paused,
                    actions: vec![GoalBarAction::KeepGoing, GoalBarAction::Clear],
                    primary: Some(GoalBarAction::KeepGoing),
                }
            }
        }
        GoalStatus::NeedsYou => GoalBarView {
            title: "Needs you".to_owned(),
            detail: goal.reason.clone().unwrap_or_else(|| goal.objective.clone()),
            tone: GoalBarTone::Warning,
            icon: GoalBarIcon::NeedsYou,
            actions: vec![GoalBarAction::KeepGoing, GoalBarAction::Clear],
            primary: Some(GoalBarAction::KeepGoing),
        },
        GoalStatus::Done => GoalBarView {
            title: "Done".to_owned(),
            detail: goal.reason.clone().unwrap_or_else(|| goal.objective.clone()),
            tone: GoalBarTone::Green,
            icon: GoalBarIcon::Done,
            actions: vec![GoalBarAction::Clear],
            primary: None,
        },
    }
}

pub fn optimistic_goal(goal: &GoalView, action: GoalBarAction, now: i64) -> Option<GoalView> {
    if action == GoalBarAction::Clear {
        return None;
    }
    if action == GoalBarAction::Pause {
        if goal.status != GoalStatus::Active {
            return Some(goal.clone());
        }
        let mut next = goal.clone();
        next.status = GoalStatus::Paused;
        next.cause = Some(GoalCause::Person);
        next.reason = Some("Paused".to_owned());
        next.updated_at = now;
        return Some(next);
    }
    if goal.status == GoalStatus::Active {
        return Some(goal.clone());
    }
    let mut next = goal.clone();
    next.cause = None;
    next.reason = None;
    next.status = GoalStatus::Active;
    next.rounds = 1;
    next.stalls = 0;
    next.updated_at = now;
    Some(next)
}

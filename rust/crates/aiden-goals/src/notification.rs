//! Desktop settle notification helpers (`renderer/lib/goal-notification.ts`).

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

pub fn goal_settle_notification(previous: Option<&GoalView>, next: Option<&GoalView>) -> Option<GoalNotification> {
    let prev = previous?;
    let next = next?;
    if prev.id != next.id || prev.status != GoalStatus::Active || next.status == GoalStatus::Active {
        return None;
    }
    settled_goal_notification(next)
}

pub fn window_shows_chat(focused: bool, pathname: &str, chat_id: &str) -> bool {
    if !focused {
        return false;
    }
    pathname == format!("/chat/{}", encode_uri_component(chat_id))
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let b = *byte;
        let unescaped =
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if unescaped {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_upper(b >> 4));
            out.push(hex_upper(b & 0x0f));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

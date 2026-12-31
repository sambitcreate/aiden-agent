//! Pure magnetic turn-card deck model, scrubber dot windowing, inertia-aware wheel stepping,
//! and cross-card `⌘F` search (`renderer/lib/turn-deck.ts`, `origin/main` `#1128`).
//!
//! port-of: renderer/lib/turn-deck.test.ts

use std::collections::BTreeSet;

use aiden_protocol::{AgentStep, AgentStepStatus, ChatMessage, ChatRole, GenerationTimeline};

use crate::chat_find::find_text_matches;
use crate::steps::activity_issue_count;
use crate::turn_outcomes::{
    is_file_mutation_tool, is_inline_raster_image, is_read_only_tool, normalize_workspace_relative_path,
    step_produced_file_path,
};

/// Visual dot indicator on the left turn scrubber rail (`TurnDotKind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnDotKind {
    Live,
    Issue,
    Diff,
    Media,
    Plain,
}

/// One prompt-and-reply turn card in `TurnDeck`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnCard {
    pub id: String,
    pub index: usize,
    /// Index into `messages` for the primary user prompt, if any.
    pub user_message_index: Option<usize>,
    /// Indices of mid-run steered user messages delivered before the reply settled.
    pub steered_user_indices: Vec<usize>,
    /// Index into `messages` for a standalone system message card, if any.
    pub system_message_index: Option<usize>,
    /// Index into `messages` for the settled assistant reply, if any.
    pub assistant_message_index: Option<usize>,
    /// Indices into `messages` for notices associated with this turn.
    pub notice_indices: Vec<usize>,
    pub is_live: bool,
    pub dot_kind: TurnDotKind,
    pub preview_prompt: String,
    pub preview_badge: Option<String>,
}

/// Visible window of scrubber rail dots (`DotWindow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DotWindow {
    pub start: usize,
    pub end: usize,
    pub indices: Vec<usize>,
    pub has_earlier: bool,
    pub has_later: bool,
}

/// Tracks trackpad inertia across wheel events so one energetic flick steps at most one turn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelGestureState {
    pub last_event_at: f64,
    pub last_abs_delta_y: f64,
    pub last_dir: i8,
    pub locked: bool,
    pub locked_at: f64,
}

/// Scroll capability of an inner scrollable bubble under the pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InnerScrollState {
    pub can_scroll_up: bool,
    pub can_scroll_down: bool,
}

/// Input to [`decide_wheel_turn_step`].
#[derive(Clone, Copy, Debug)]
pub struct WheelTurnInput {
    pub delta_x: f64,
    pub delta_y: f64,
    /// `0` = pixels, `1` = lines (discrete mouse wheel), `2` = pages.
    pub delta_mode: u8,
    pub viewport_height: f64,
    pub now_ms: f64,
    pub gesture: WheelGestureState,
    pub inner_scroll: Option<InnerScrollState>,
}

/// Decision returned by [`decide_wheel_turn_step`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WheelTurnDecision {
    Ignore { next_gesture: WheelGestureState },
    InnerScroll { next_gesture: WheelGestureState },
    AbsorbMomentum { next_gesture: WheelGestureState },
    Step { delta: i8, next_gesture: WheelGestureState },
}

pub const WHEEL_MIN_DELTA_PX: f64 = 6.0;
const WHEEL_LINE_HEIGHT_PX: f64 = 32.0;
pub const WHEEL_IDLE_RESET_MS: f64 = 100.0;
pub const WHEEL_REFRACTORY_MS: f64 = 110.0;
pub const WHEEL_DISCRETE_COOLDOWN_MS: f64 = 55.0;

/// One `⌘F` match located inside a [`TurnCard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnCardMatch {
    pub card_index: usize,
    pub local_index: usize,
}

/// Normalizes wheel delta across pixel (`0`), line (`1`), and page (`2`) modes.
#[must_use]
pub fn normalize_wheel_delta(delta: f64, delta_mode: u8, viewport_height: f64) -> f64 {
    match delta_mode {
        1 => delta * WHEEL_LINE_HEIGHT_PX,
        2 => delta * viewport_height.max(120.0),
        _ => delta,
    }
}

fn summarize_assistant_dot(message: Option<&ChatMessage>) -> (TurnDotKind, Option<String>) {
    let Some(message) = message else {
        return (TurnDotKind::Plain, None);
    };
    let timeline = message.timeline.as_ref();
    if message.provider_failure.is_some()
        || timeline.is_some_and(|tl| tl.claim_check.is_some() || activity_issue_count(tl) > 0)
    {
        return (TurnDotKind::Issue, Some("Issue".to_owned()));
    }

    let mut seen_paths = BTreeSet::new();
    if let Some(tl) = timeline {
        for step in &tl.steps {
            let AgentStep::Tool(tool) = step else { continue };
            if tool.status != AgentStepStatus::Completed || is_read_only_tool(&tool.tool_name) {
                continue;
            }
            if is_file_mutation_tool(&tool.tool_name)
                || step_produced_file_path(tool).is_some()
                || tool.line_changes.is_some()
            {
                let raw = step_produced_file_path(tool).or(tool.target.as_deref());
                let key = normalize_workspace_relative_path(raw)
                    .or_else(|| raw.map(str::to_owned))
                    .unwrap_or_else(|| tool.id.clone());
                seen_paths.insert(key);
            }
        }
    }
    if !seen_paths.is_empty() {
        let count = seen_paths.len();
        let badge = if count == 1 { "1 file".to_owned() } else { format!("{count} files") };
        return (TurnDotKind::Diff, Some(badge));
    }

    let html_count = message.extra.get("htmlArtifacts").and_then(|v| v.as_array()).map_or(0, Vec::len);
    let ui_count = message.extra.get("uiVisuals").and_then(|v| v.as_array()).map_or(0, Vec::len);
    let visual_count = html_count + ui_count;
    if visual_count > 0 {
        let badge = if visual_count == 1 { "Visual".to_owned() } else { format!("{visual_count} visuals") };
        return (TurnDotKind::Media, Some(badge));
    }

    if let Some(atts) = &message.attachments {
        let image_count = atts
            .iter()
            .filter(|a| !aiden_shared::browser_element_grab::is_grabbed_element_thumbnail_id(&a.id))
            .filter(|a| is_inline_raster_image(a))
            .count();
        if image_count > 0 {
            let badge = if image_count == 1 { "1 image".to_owned() } else { format!("{image_count} images") };
            return (TurnDotKind::Media, Some(badge));
        }
    }

    (TurnDotKind::Plain, None)
}

fn preview_text_for_message(message: &ChatMessage) -> String {
    let raw = message.content.as_str();
    // Bound scanning to first 512 chars so large pasted prompts stay O(1).
    let mut sample = String::new();
    let mut truncated = false;
    let mut prev_ws = false;
    for (char_count, ch) in raw.trim().chars().enumerate() {
        if char_count >= 512 {
            truncated = true;
            break;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                sample.push(' ');
                prev_ws = true;
            }
        } else {
            sample.push(ch);
            prev_ws = false;
        }
    }
    let trimmed = sample.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.chars().count() > 96 || truncated {
        let head: String = trimmed.chars().take(95).collect();
        format!("{head}…")
    } else {
        trimmed.to_owned()
    }
}

fn preview_prompt_text(user: Option<&ChatMessage>, assistant: Option<&ChatMessage>) -> String {
    if let Some(u) = user {
        let t = preview_text_for_message(u);
        if !t.is_empty() {
            return t;
        }
    }
    if let Some(a) = assistant {
        let t = preview_text_for_message(a);
        if !t.is_empty() {
            return t;
        }
    }
    if let Some(atts) = user.and_then(|u| u.attachments.as_ref()).filter(|a| !a.is_empty()) {
        return if atts.len() == 1 {
            format!("Attachment: {}", atts[0].name.as_str())
        } else {
            format!("{} attachments", atts.len())
        };
    }
    "Reply".to_owned()
}

fn is_notice_message(msg: &ChatMessage) -> bool {
    msg.extra.contains_key("notice")
}

/// Groups a conversation's flat `messages` plus optional live streaming run into prompt+reply
/// [`TurnCard`]s.
#[must_use]
pub fn group_turn_cards(messages: &[ChatMessage], live_active: bool) -> Vec<TurnCard> {
    let mut cards: Vec<TurnCard> = Vec::new();
    let mut pending_notices: Vec<usize> = Vec::new();

    for (idx, msg) in messages.iter().enumerate() {
        if is_notice_message(msg) {
            if let Some(last) = cards.last_mut() {
                last.notice_indices.push(idx);
            } else {
                pending_notices.push(idx);
            }
            continue;
        }
        match msg.role {
            ChatRole::User => {
                // Consecutive user messages before an assistant reply (mid-run steering) always
                // fold onto the open turn so starting or ending a live run never regroups cards.
                if let Some(last) = cards.last_mut()
                    && last.assistant_message_index.is_none()
                    && last.user_message_index.is_some()
                    && last.system_message_index.is_none()
                {
                    last.steered_user_indices.push(idx);
                    continue;
                }
                let card_index = cards.len();
                let mut notices = Vec::new();
                std::mem::swap(&mut notices, &mut pending_notices);
                cards.push(TurnCard {
                    id: format!("turn-{}", msg.id),
                    index: card_index,
                    user_message_index: Some(idx),
                    steered_user_indices: Vec::new(),
                    system_message_index: None,
                    assistant_message_index: None,
                    notice_indices: notices,
                    is_live: false,
                    dot_kind: TurnDotKind::Plain,
                    preview_prompt: preview_prompt_text(Some(msg), None),
                    preview_badge: None,
                });
            }
            ChatRole::Assistant => {
                let (dot_kind, preview_badge) = summarize_assistant_dot(Some(msg));
                if let Some(last) = cards.last_mut()
                    && last.assistant_message_index.is_none()
                    && last.system_message_index.is_none()
                {
                    last.assistant_message_index = Some(idx);
                    last.dot_kind = dot_kind;
                    last.preview_badge = preview_badge;
                    let user_msg = last.user_message_index.and_then(|i| messages.get(i));
                    last.preview_prompt = preview_prompt_text(user_msg, Some(msg));
                } else {
                    let card_index = cards.len();
                    let mut notices = Vec::new();
                    std::mem::swap(&mut notices, &mut pending_notices);
                    cards.push(TurnCard {
                        id: format!("turn-{}", msg.id),
                        index: card_index,
                        user_message_index: None,
                        steered_user_indices: Vec::new(),
                        system_message_index: None,
                        assistant_message_index: Some(idx),
                        notice_indices: notices,
                        is_live: false,
                        dot_kind,
                        preview_prompt: preview_prompt_text(None, Some(msg)),
                        preview_badge,
                    });
                }
            }
            ChatRole::System => {
                let card_index = cards.len();
                let mut notices = Vec::new();
                std::mem::swap(&mut notices, &mut pending_notices);
                cards.push(TurnCard {
                    id: format!("turn-{}", msg.id),
                    index: card_index,
                    user_message_index: None,
                    steered_user_indices: Vec::new(),
                    system_message_index: Some(idx),
                    assistant_message_index: None,
                    notice_indices: notices,
                    is_live: false,
                    dot_kind: TurnDotKind::Plain,
                    preview_prompt: preview_text_for_message(msg),
                    preview_badge: None,
                });
            }
        }
    }

    if !pending_notices.is_empty() {
        let first_id = messages.get(pending_notices[0]).map_or("notice", |m| m.id.as_str());
        let card_index = cards.len();
        cards.push(TurnCard {
            id: format!("turn-{first_id}"),
            index: card_index,
            user_message_index: None,
            steered_user_indices: Vec::new(),
            system_message_index: None,
            assistant_message_index: None,
            notice_indices: pending_notices,
            is_live: false,
            dot_kind: TurnDotKind::Plain,
            preview_prompt: "Notice".to_owned(),
            preview_badge: None,
        });
    }

    if live_active {
        if let Some(last) = cards.last_mut()
            && last.assistant_message_index.is_none()
            && last.system_message_index.is_none()
        {
            last.is_live = true;
            last.dot_kind = TurnDotKind::Live;
            last.preview_badge = Some("Working…".to_owned());
        } else {
            let card_index = cards.len();
            cards.push(TurnCard {
                id: "turn-live".to_owned(),
                index: card_index,
                user_message_index: None,
                steered_user_indices: Vec::new(),
                system_message_index: None,
                assistant_message_index: None,
                notice_indices: Vec::new(),
                is_live: true,
                dot_kind: TurnDotKind::Live,
                preview_prompt: "Working…".to_owned(),
                preview_badge: Some("Working…".to_owned()),
            });
        }
    }

    cards
}

/// Computes the visible scrubber dot window centered around `active_index` (`max_dots` defaults to 11).
#[must_use]
pub fn compute_visible_dot_window(total: usize, active_index: usize, max_dots: usize) -> DotWindow {
    if total == 0 {
        return DotWindow { start: 0, end: 0, indices: Vec::new(), has_earlier: false, has_later: false };
    }
    let safe_max = max_dots.max(1);
    if total <= safe_max {
        return DotWindow {
            start: 0,
            end: total - 1,
            indices: (0..total).collect(),
            has_earlier: false,
            has_later: false,
        };
    }
    let clamped = active_index.min(total - 1);
    let half = safe_max / 2;
    let (start, end) = if clamped < half {
        (0, safe_max - 1)
    } else if clamped + (safe_max - half) >= total {
        (total - safe_max, total - 1)
    } else {
        (clamped - half, clamped - half + safe_max - 1)
    };
    DotWindow { start, end, indices: (start..=end).collect(), has_earlier: start > 0, has_later: end + 1 < total }
}

/// Inertia-aware magnetic wheel state machine (`decideWheelTurnStep`).
#[must_use]
pub fn decide_wheel_turn_step(input: WheelTurnInput) -> WheelTurnDecision {
    let norm_x = normalize_wheel_delta(input.delta_x, input.delta_mode, input.viewport_height);
    let norm_y = normalize_wheel_delta(input.delta_y, input.delta_mode, input.viewport_height);
    let abs_y = norm_y.abs();

    if norm_x.abs() > abs_y || abs_y < WHEEL_MIN_DELTA_PX {
        return WheelTurnDecision::Ignore { next_gesture: input.gesture };
    }

    let dir: i8 = if norm_y > 0.0 { 1 } else { -1 };
    let idle_gap = input.now_ms - input.gesture.last_event_at;
    let is_discrete = input.delta_mode == 1;
    let same_stream = input.gesture.last_dir == dir && idle_gap < WHEEL_IDLE_RESET_MS;

    if let Some(inner) = input.inner_scroll {
        let can_scroll = if dir > 0 { inner.can_scroll_down } else { inner.can_scroll_up };
        if can_scroll {
            return WheelTurnDecision::InnerScroll {
                next_gesture: WheelGestureState {
                    last_event_at: input.now_ms,
                    last_abs_delta_y: abs_y,
                    last_dir: dir,
                    locked: true,
                    locked_at: input.now_ms,
                },
            };
        }
    }

    if is_discrete {
        if input.gesture.locked
            && input.gesture.last_dir == dir
            && input.now_ms - input.gesture.locked_at < WHEEL_DISCRETE_COOLDOWN_MS
        {
            return WheelTurnDecision::AbsorbMomentum {
                next_gesture: WheelGestureState {
                    last_event_at: input.now_ms,
                    last_abs_delta_y: abs_y,
                    last_dir: dir,
                    ..input.gesture
                },
            };
        }
    } else if input.gesture.locked && same_stream {
        let past_refractory = input.now_ms - input.gesture.locked_at >= WHEEL_REFRACTORY_MS;
        let sharp_reaccel = past_refractory && abs_y > input.gesture.last_abs_delta_y * 1.45 + 6.0;
        if !sharp_reaccel {
            return WheelTurnDecision::AbsorbMomentum {
                next_gesture: WheelGestureState {
                    last_event_at: input.now_ms,
                    last_abs_delta_y: abs_y,
                    last_dir: dir,
                    ..input.gesture
                },
            };
        }
    }

    WheelTurnDecision::Step {
        delta: dir,
        next_gesture: WheelGestureState {
            last_event_at: input.now_ms,
            last_abs_delta_y: abs_y,
            last_dir: dir,
            locked: true,
            locked_at: input.now_ms,
        },
    }
}

fn scan_card_text(
    out: &mut Vec<TurnCardMatch>,
    card_index: usize,
    local_index: &mut usize,
    haystack: &str,
    raw_query: &str,
    limit: usize,
) {
    if haystack.is_empty() || out.len() >= limit {
        return;
    }
    let remaining = limit - out.len();
    for _ in find_text_matches(haystack, raw_query, remaining) {
        out.push(TurnCardMatch { card_index, local_index: *local_index });
        *local_index += 1;
    }
}

fn scan_card_message(
    out: &mut Vec<TurnCardMatch>,
    card_index: usize,
    local_index: &mut usize,
    msg: &ChatMessage,
    raw_query: &str,
    limit: usize,
) {
    scan_card_text(out, card_index, local_index, msg.content.as_str(), raw_query, limit);
    for key in ["uiVisuals", "htmlArtifacts"] {
        if let Some(items) = msg.extra.get(key).and_then(|v| v.as_array()) {
            for item in items {
                if let Some(title) = item.get("title").and_then(|v| v.as_str()) {
                    scan_card_text(out, card_index, local_index, title, raw_query, limit);
                }
            }
        }
    }
}

/// Searches across all [`TurnCard`]s (user prompt, steered user prompts, assistant reply or live
/// streaming text, notices, and visual titles) so `⌘F` jumps directly to matching cards without
/// mounting off-screen cards.
#[must_use]
pub fn find_turn_card_matches(
    cards: &[TurnCard],
    messages: &[ChatMessage],
    live_content: Option<&str>,
    raw_query: &str,
    limit: usize,
) -> Vec<TurnCardMatch> {
    if raw_query.trim().is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (card_index, card) in cards.iter().enumerate() {
        if out.len() >= limit {
            break;
        }
        let mut local_index = 0usize;
        if let Some(sys) = card.system_message_index.and_then(|i| messages.get(i)) {
            scan_card_message(&mut out, card_index, &mut local_index, sys, raw_query, limit);
        }
        if let Some(u) = card.user_message_index.and_then(|i| messages.get(i)) {
            scan_card_message(&mut out, card_index, &mut local_index, u, raw_query, limit);
        }
        for &si in &card.steered_user_indices {
            if let Some(s) = messages.get(si) {
                scan_card_message(&mut out, card_index, &mut local_index, s, raw_query, limit);
            }
        }
        if card.is_live {
            if let Some(live) = live_content {
                scan_card_text(&mut out, card_index, &mut local_index, live, raw_query, limit);
            }
        } else if let Some(a) = card.assistant_message_index.and_then(|i| messages.get(i)) {
            scan_card_message(&mut out, card_index, &mut local_index, a, raw_query, limit);
        }
        for &ni in &card.notice_indices {
            if let Some(n) = messages.get(ni) {
                scan_card_message(&mut out, card_index, &mut local_index, n, raw_query, limit);
            }
        }
    }
    out
}

/// Convenience helper for whether a live card has active streaming timeline work.
#[must_use]
pub fn has_live_timeline_work(timeline: Option<&GenerationTimeline>) -> bool {
    timeline.is_some_and(|tl| !tl.steps.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(id: &str, role: &str, content: &str) -> ChatMessage {
        serde_json::from_value(json!({
            "id": id,
            "role": role,
            "content": content,
            "createdAt": 1
        }))
        .expect("valid ChatMessage")
    }

    /// ts: keeps live prompt and mid-run steer grouping identical via advanceTurnDeckLiveGrouping
    #[test]
    fn groups_turns_with_steered_messages_and_live_run() {
        let messages = vec![
            msg("u1", "user", "First prompt"),
            msg("a1", "assistant", "First reply"),
            msg("sys1", "system", "System note"),
            msg("u2", "user", "Second prompt"),
            msg("u3", "user", "Steered follow-up"),
        ];
        let live_cards = group_turn_cards(&messages, true);
        assert_eq!(live_cards.len(), 3);
        assert_eq!(live_cards[0].user_message_index, Some(0));
        assert_eq!(live_cards[0].assistant_message_index, Some(1));
        assert!(!live_cards[0].is_live);
        assert_eq!(live_cards[1].system_message_index, Some(2));
        assert_eq!(live_cards[2].user_message_index, Some(3));
        assert_eq!(live_cards[2].steered_user_indices, vec![4]);
        assert!(live_cards[2].is_live);
        assert_eq!(live_cards[2].dot_kind, TurnDotKind::Live);

        // Ending the live run keeps the steered prompt grouped on the same turn card.
        let idle_cards = group_turn_cards(&messages, false);
        assert_eq!(idle_cards.len(), 3);
        assert_eq!(idle_cards[2].id, live_cards[2].id);
        assert_eq!(idle_cards[2].steered_user_indices, vec![4]);
        assert!(!idle_cards[2].is_live);
    }

    /// ts: shows all dots when within cap and slides a bounded window for long chats
    #[test]
    fn dot_window_centers_around_active_index() {
        let small = compute_visible_dot_window(4, 2, 11);
        assert_eq!(small.indices, vec![0, 1, 2, 3]);
        assert!(!small.has_earlier && !small.has_later);

        let mid = compute_visible_dot_window(30, 15, 11);
        assert_eq!(mid.indices.len(), 11);
        assert_eq!(mid.start, 10);
        assert_eq!(mid.end, 20);
        assert!(mid.has_earlier && mid.has_later);

        let end = compute_visible_dot_window(30, 29, 11);
        assert_eq!(end.start, 19);
        assert_eq!(end.end, 29);
        assert!(end.has_earlier && !end.has_later);
    }

    /// ts: ignores horizontal scroll gestures so OutcomeShelf scrolls freely
    #[test]
    fn wheel_state_machine_absorbs_trackpad_momentum_and_steps_discrete_wheel() {
        let g0 = WheelGestureState::default();
        // Horizontal gesture ignored.
        let horiz = decide_wheel_turn_step(WheelTurnInput {
            delta_x: 40.0,
            delta_y: 10.0,
            delta_mode: 0,
            viewport_height: 600.0,
            now_ms: 1000.0,
            gesture: g0,
            inner_scroll: None,
        });
        assert!(matches!(horiz, WheelTurnDecision::Ignore { .. }));

        // Initial downward flick steps +1.
        let first = decide_wheel_turn_step(WheelTurnInput {
            delta_x: 0.0,
            delta_y: 42.0,
            delta_mode: 0,
            viewport_height: 600.0,
            now_ms: 1000.0,
            gesture: g0,
            inner_scroll: None,
        });
        let WheelTurnDecision::Step { delta: 1, next_gesture: g1 } = first else {
            panic!("expected Step(+1), got {first:?}");
        };

        // Decaying momentum tail 20ms later is absorbed.
        let tail = decide_wheel_turn_step(WheelTurnInput {
            delta_x: 0.0,
            delta_y: 28.0,
            delta_mode: 0,
            viewport_height: 600.0,
            now_ms: 1020.0,
            gesture: g1,
            inner_scroll: None,
        });
        assert!(matches!(tail, WheelTurnDecision::AbsorbMomentum { .. }));

        // After idle pause (>100ms), new flick steps again.
        let second = decide_wheel_turn_step(WheelTurnInput {
            delta_x: 0.0,
            delta_y: 20.0,
            delta_mode: 0,
            viewport_height: 600.0,
            now_ms: 1200.0,
            gesture: g1,
            inner_scroll: None,
        });
        assert!(matches!(second, WheelTurnDecision::Step { delta: 1, .. }));

        // Inner scroll consumes first when bubble can scroll down.
        let inner = decide_wheel_turn_step(WheelTurnInput {
            delta_x: 0.0,
            delta_y: 30.0,
            delta_mode: 0,
            viewport_height: 600.0,
            now_ms: 1400.0,
            gesture: g0,
            inner_scroll: Some(InnerScrollState { can_scroll_up: false, can_scroll_down: true }),
        });
        assert!(matches!(inner, WheelTurnDecision::InnerScroll { .. }));

        // Discrete mouse wheel (`delta_mode = 1`) steps cleanly after 55ms cooldown.
        let d1 = decide_wheel_turn_step(WheelTurnInput {
            delta_x: 0.0,
            delta_y: 1.0,
            delta_mode: 1,
            viewport_height: 600.0,
            now_ms: 2000.0,
            gesture: g0,
            inner_scroll: None,
        });
        let WheelTurnDecision::Step { delta: 1, next_gesture: gd1 } = d1 else {
            panic!("expected discrete step");
        };
        let d2 = decide_wheel_turn_step(WheelTurnInput {
            delta_x: 0.0,
            delta_y: 1.0,
            delta_mode: 1,
            viewport_height: 600.0,
            now_ms: 2060.0,
            gesture: gd1,
            inner_scroll: None,
        });
        assert!(matches!(d2, WheelTurnDecision::Step { delta: 1, .. }));
    }

    /// ts: finds matches across all turns including visual titles without mounting off-screen cards
    #[test]
    fn find_turn_card_matches_scans_all_cards_including_live_text() {
        let messages = vec![
            msg("u1", "user", "Explain Aurora borealis"),
            msg("a1", "assistant", "Aurora happens near the poles."),
            msg("u2", "user", "Second question"),
            msg("a2", "assistant", "Unrelated answer."),
            msg("u3", "user", "Streaming question"),
        ];
        let cards = group_turn_cards(&messages, true);
        let hits = find_turn_card_matches(&cards, &messages, Some("Live aurora stream!"), "aurora", 100);
        assert_eq!(
            hits,
            vec![
                TurnCardMatch { card_index: 0, local_index: 0 },
                TurnCardMatch { card_index: 0, local_index: 1 },
                TurnCardMatch { card_index: 2, local_index: 0 },
            ]
        );
    }
}

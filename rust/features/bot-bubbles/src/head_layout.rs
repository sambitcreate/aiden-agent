//! Bot bubbles: the layout math for heads, the × target, the peek and the mini
//! chat. Pure functions over CSS pixels of one area (the overlay's display work
//! area, or the Aiden window's content). Mirrors `renderer/bot-bubbles/head-layout.ts`.

use std::collections::HashMap;

use crate::shared::{BOT_BUBBLE_HEAD_SIZE, BotBubbleSide, clamp_bubble_share};

/// A head's diameter.
pub const HEAD_SIZE: f64 = BOT_BUBBLE_HEAD_SIZE;
/// The gap between a head and its area's side, top and bottom.
pub const EDGE_MARGIN: f64 = 14.0;
/// The gap between two heads stacked on one side.
pub const STACK_GAP: f64 = 12.0;
/// How far ahead a flick is projected when choosing the side (ms of travel).
pub const FLICK_SIDE_MS: f64 = 160.0;
/// How far a flick carries the head up or down (ms of travel).
pub const FLICK_Y_MS: f64 = 120.0;
/// The × target's diameter, its centre's height above the bottom, and its pull radius.
pub const CLOSE_TARGET_SIZE: f64 = 58.0;
pub const CLOSE_TARGET_BOTTOM: f64 = 92.0;
pub const CLOSE_TARGET_PULL: f64 = 84.0;
/// One arrow press moves a head this far up or down.
pub const KEYBOARD_STEP: f64 = 40.0;
/// The mini chat's width bounds, its height cap, and its distance from the head.
pub const MINI_CHAT_MIN_WIDTH: f64 = 230.0;
pub const MINI_CHAT_MAX_WIDTH: f64 = 340.0;
pub const MINI_CHAT_MAX_HEIGHT: f64 = 440.0;
pub const MINI_CHAT_HEAD_GAP: f64 = 14.0;
/// The mini chat sits this far above the head's top, so the pointer meets the head near the chat's top.
pub const MINI_CHAT_RISE: f64 = 28.0;
/// The pointer stays this far from the chat's top and bottom corners.
pub const MINI_CHAT_CARET_INSET: f64 = 22.0;
/// The peek's width cap and its distance from the head.
pub const PEEK_MAX_WIDTH: f64 = 230.0;
pub const PEEK_GAP: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BubbleArea {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadPosition {
    /// The head's left edge.
    pub x: f64,
    /// The head's top edge.
    pub y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadSpot {
    pub side: BotBubbleSide,
    /// The head's top edge in pixels.
    pub y: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StackInput {
    pub id: String,
    pub side: BotBubbleSide,
    /// Where the head would like its top edge, in pixels.
    pub y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Velocity {
    pub x: f64,
    pub y: f64,
}

fn clamp(value: f64, min: f64, max: f64) -> f64 {
    value.max(min).min(min.max(max))
}

/// The lowest top edge a head may have in this area.
fn max_head_y(area: BubbleArea) -> f64 {
    (area.height - EDGE_MARGIN - HEAD_SIZE).max(EDGE_MARGIN)
}

/// A head's top edge, kept inside the area's margins.
pub fn clamp_head_y(y: f64, area: BubbleArea) -> f64 {
    clamp(y, EDGE_MARGIN, max_head_y(area))
}

/// A head's left edge on a side.
pub fn head_x(side: BotBubbleSide, area: BubbleArea) -> f64 {
    match side {
        BotBubbleSide::Left => EDGE_MARGIN,
        BotBubbleSide::Right => (area.width - EDGE_MARGIN - HEAD_SIZE).max(EDGE_MARGIN),
    }
}

/// Where a head wants its top edge, kept inside the area but not the margins.
pub fn wanted_head_y(y: f64, area: BubbleArea) -> f64 {
    clamp(y, 0.0, (area.height - HEAD_SIZE).max(0.0))
}

/// A saved share (0..=1 of the area height less one head) as the head's wanted top edge.
pub fn share_to_y(share: f64, area: BubbleArea) -> f64 {
    clamp_bubble_share(share) * (area.height - HEAD_SIZE).max(0.0)
}

/// A head's top edge as the share that is saved, so it survives display and window resizes.
pub fn y_to_share(y: f64, area: BubbleArea) -> f64 {
    let free = area.height - HEAD_SIZE;
    if free <= 0.0 { 0.0 } else { clamp_bubble_share(y / free) }
}

/// Where each head draws: heads on one side keep their order by wanted height
/// and never overlap (a `STACK_GAP` between them).
pub fn stack_heads(heads: &[StackInput], area: BubbleArea) -> HashMap<String, HeadPosition> {
    let mut placed = HashMap::with_capacity(heads.len());
    let step = HEAD_SIZE + STACK_GAP;
    for side in [BotBubbleSide::Left, BotBubbleSide::Right] {
        let mut column: Vec<(usize, &StackInput)> =
            heads.iter().enumerate().filter(|(_, head)| head.side == side).collect();
        column.sort_by(|(li, lh), (ri, rh)| lh.y.total_cmp(&rh.y).then_with(|| li.cmp(ri)));
        let mut ys: Vec<f64> = column.iter().map(|(_, head)| clamp_head_y(head.y, area)).collect();
        for index in 1..ys.len() {
            ys[index] = ys[index].max(ys[index - 1] + step);
        }
        let bottom = max_head_y(area);
        for index in (0..ys.len()).rev() {
            let limit = if index == ys.len() - 1 { bottom } else { ys[index + 1] - step };
            ys[index] = ys[index].min(limit).max(EDGE_MARGIN);
        }
        let x = head_x(side, area);
        for ((_, head), y) in column.into_iter().zip(ys) {
            placed.insert(head.id.clone(), HeadPosition { x, y });
        }
    }
    placed
}

/// Where a released head lands.
pub fn release_head(position: HeadPosition, velocity: Velocity, area: BubbleArea) -> HeadSpot {
    let projected_centre = position.x + HEAD_SIZE / 2.0 + velocity.x * FLICK_SIDE_MS;
    HeadSpot {
        side: if projected_centre < area.width / 2.0 { BotBubbleSide::Left } else { BotBubbleSide::Right },
        y: wanted_head_y(position.y + velocity.y * FLICK_Y_MS, area),
    }
}

/// The × target's centre while a head is dragged.
pub fn close_target_centre(area: BubbleArea) -> HeadPosition {
    HeadPosition { x: area.width / 2.0, y: area.height - CLOSE_TARGET_BOTTOM }
}

/// Whether a dragged head (its top-left) is close enough to the × target to be pulled in.
pub fn is_over_close_target(position: HeadPosition, area: BubbleArea) -> bool {
    let target = close_target_centre(area);
    let dx = position.x + HEAD_SIZE / 2.0 - target.x;
    let dy = position.y + HEAD_SIZE / 2.0 - target.y;
    dx.hypot(dy) <= CLOSE_TARGET_PULL
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadMoveKey {
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
}

pub fn parse_head_move_key(key: &str) -> Option<HeadMoveKey> {
    match key {
        "ArrowLeft" => Some(HeadMoveKey::ArrowLeft),
        "ArrowRight" => Some(HeadMoveKey::ArrowRight),
        "ArrowUp" => Some(HeadMoveKey::ArrowUp),
        "ArrowDown" => Some(HeadMoveKey::ArrowDown),
        _ => None,
    }
}

/// An arrow key on a focused head: left and right switch sides, up and down move it a step.
pub fn move_head_with_key(spot: HeadSpot, key: HeadMoveKey, area: BubbleArea) -> HeadSpot {
    match key {
        HeadMoveKey::ArrowLeft => HeadSpot { side: BotBubbleSide::Left, y: clamp_head_y(spot.y, area) },
        HeadMoveKey::ArrowRight => HeadSpot { side: BotBubbleSide::Right, y: clamp_head_y(spot.y, area) },
        HeadMoveKey::ArrowUp => HeadSpot { side: spot.side, y: clamp_head_y(spot.y - KEYBOARD_STEP, area) },
        HeadMoveKey::ArrowDown => HeadSpot { side: spot.side, y: clamp_head_y(spot.y + KEYBOARD_STEP, area) },
    }
}

/// The wanted spot to save for a head put at `spot`, keeping the chosen order.
pub fn place_head_in_stack(heads: &[StackInput], id: &str, spot: HeadSpot, area: BubbleArea) -> HeadSpot {
    let free = (area.height - HEAD_SIZE).max(0.0);
    let others: Vec<StackInput> =
        heads.iter().filter(|head| head.id != id && head.side == spot.side).cloned().collect();
    let shown = stack_heads(&others, area);
    let mut column = others;
    column.sort_by(|a, b| shown[&a.id].y.total_cmp(&shown[&b.id].y));
    let rank = column.iter().filter(|head| shown[&head.id].y <= spot.y).count();
    let low = if rank > 0 { wanted_head_y(column[rank - 1].y, area) } else { 0.0 };
    let high = if rank < column.len() { wanted_head_y(column[rank].y, area) } else { free };
    let drawn = clamp_head_y(spot.y, area);
    let zone_low = if drawn <= EDGE_MARGIN { 0.0 } else { drawn };
    let zone_high = if drawn <= EDGE_MARGIN {
        EDGE_MARGIN.min(free)
    } else if drawn >= max_head_y(area) {
        free
    } else {
        drawn
    };
    let from = low.max(zone_low);
    let to = high.min(zone_high);
    let wanted = wanted_head_y(spot.y, area);
    let inside = |y: f64| y > low && y < high;
    if wanted >= from && wanted <= to && inside(wanted) {
        return HeadSpot { side: spot.side, y: wanted };
    }
    let middle = if from <= to && inside((from + to) / 2.0) { (from + to) / 2.0 } else { (low + high) / 2.0 };
    HeadSpot { side: spot.side, y: middle }
}

/// An arrow key on a head in its stack. Up and Down jump past a neighbour if a
/// step would land on it.
pub fn move_stacked_head_with_key(
    heads: &[StackInput],
    id: &str,
    key: HeadMoveKey,
    area: BubbleArea,
) -> Option<HeadSpot> {
    let shown = stack_heads(heads, area);
    let me = heads.iter().find(|head| head.id == id)?;
    let at = shown.get(id)?;
    if matches!(key, HeadMoveKey::ArrowLeft | HeadMoveKey::ArrowRight) {
        return Some(place_head_in_stack(
            heads,
            id,
            move_head_with_key(HeadSpot { side: me.side, y: at.y }, key, area),
            area,
        ));
    }
    let step = HEAD_SIZE + STACK_GAP;
    let neighbours: Vec<f64> =
        heads.iter().filter(|head| head.id != id && head.side == me.side).map(|head| shown[&head.id].y).collect();
    let y = if key == HeadMoveKey::ArrowUp {
        let mut candidate = at.y - KEYBOARD_STEP;
        let mut above: Vec<f64> = neighbours.into_iter().filter(|&other| other < at.y).collect();
        above.sort_by(|a, b| b.total_cmp(a));
        if let Some(&nearest) = above.first()
            && candidate < nearest + step
        {
            candidate = nearest - step;
        }
        candidate
    } else {
        let mut candidate = at.y + KEYBOARD_STEP;
        let mut below: Vec<f64> = neighbours.into_iter().filter(|&other| other > at.y).collect();
        below.sort_by(|a, b| a.total_cmp(b));
        if let Some(&nearest) = below.first()
            && candidate + step > nearest
        {
            candidate = nearest + step;
        }
        candidate
    };
    Some(place_head_in_stack(heads, id, HeadSpot { side: me.side, y }, area))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MiniChatPlacement {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Which side of the chat its pointer is on: the head's side.
    pub caret_side: BotBubbleSide,
    /// The pointer's centre, from the chat's top edge.
    pub caret_y: f64,
}

/// The mini chat beside its head, on the side away from the edge, kept inside
/// the area, with its pointer aimed at the head's centre.
pub fn mini_chat_placement(head: HeadPosition, side: BotBubbleSide, area: BubbleArea) -> MiniChatPlacement {
    let width = clamp(area.width - HEAD_SIZE - 3.0 * EDGE_MARGIN, MINI_CHAT_MIN_WIDTH, MINI_CHAT_MAX_WIDTH);
    let height = MINI_CHAT_MAX_HEIGHT.min(area.height - 2.0 * EDGE_MARGIN).max(0.0);
    let wanted_x = match side {
        BotBubbleSide::Right => head.x - MINI_CHAT_HEAD_GAP - width,
        BotBubbleSide::Left => head.x + HEAD_SIZE + MINI_CHAT_HEAD_GAP,
    };
    let x = clamp(wanted_x, EDGE_MARGIN, area.width - EDGE_MARGIN - width);
    let y = clamp(head.y - MINI_CHAT_RISE, EDGE_MARGIN, area.height - EDGE_MARGIN - height);
    let caret_y = clamp(head.y + HEAD_SIZE / 2.0 - y, MINI_CHAT_CARET_INSET, height - MINI_CHAT_CARET_INSET);
    MiniChatPlacement { x, y, width, height, caret_side: side, caret_y }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PeekPlacement {
    pub side: BotBubbleSide,
    pub x: f64,
    pub y: f64,
    pub max_width: f64,
}

/// The hover peek beside a head, on the inner side.
pub fn peek_placement(head: HeadPosition, side: BotBubbleSide, area: BubbleArea) -> PeekPlacement {
    let room = match side {
        BotBubbleSide::Right => head.x - PEEK_GAP - EDGE_MARGIN,
        BotBubbleSide::Left => area.width - (head.x + HEAD_SIZE + PEEK_GAP) - EDGE_MARGIN,
    };
    PeekPlacement {
        side,
        x: match side {
            BotBubbleSide::Right => head.x - PEEK_GAP,
            BotBubbleSide::Left => head.x + HEAD_SIZE + PEEK_GAP,
        },
        y: head.y + HEAD_SIZE / 2.0,
        max_width: PEEK_MAX_WIDTH.min(room).max(0.0),
    }
}
